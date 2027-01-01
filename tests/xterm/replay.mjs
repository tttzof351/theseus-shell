import assert from 'node:assert/strict';
import { createRequire } from 'node:module';

const require = createRequire(import.meta.url);
const { Terminal } = require('@xterm/headless');
const { Unicode11Addon } = require('@xterm/addon-unicode11');

const spinner = /[\u2800-\u28ff]/u;
const homeErase = '\x1b[1;1H\x1b[J';
const publishScroll = '\x1b[65535;1H\n';

function lines(buffer, first, end) {
  return Array.from({ length: end - first }, (_, i) => buffer.getLine(first + i).translateToString(true)).join('\n');
}

export function snapshot(terminal) {
  const active = terminal.buffer.active;
  const normal = terminal.buffer.normal;
  return {
    size: [terminal.cols, terminal.rows],
    alternate: active.type === 'alternate',
    cursor: [active.cursorX, active.cursorY],
    screen: lines(active, active.baseY, active.baseY + terminal.rows),
    normal: lines(normal, 0, normal.length),
    history: lines(normal, 0, normal.baseY),
  };
}

function check(terminal, expected, name) {
  const state = snapshot(terminal);
  assert.equal(state.alternate, expected.alternate ?? false, `${name}: active buffer`);
  if (expected.size) assert.deepEqual(state.size, expected.size, `${name}: terminal size`);
  assert.ok(!spinner.test(state.history), `${name}: spinner leaked into native history`);
  for (const text of expected.screenContains ?? []) {
    assert.ok(state.screen.includes(text), `${name}: screen missing ${text}`);
  }
  for (const [key, haystack] of [['screenExcludes', state.screen], ['normalExcludes', state.normal], ['historyExcludes', state.history]]) {
    for (const text of expected[key] ?? []) assert.ok(!haystack.includes(text), `${name}: ${key} contains ${text}`);
  }
  for (const [marker, color] of expected.foregrounds ?? []) {
    const rows = state.screen.split('\n');
    const row = rows.findIndex(line => line.includes(marker));
    assert.ok(row >= 0, name + ': missing visible marker ' + marker);
    const buffer = terminal.buffer.active;
    const cell = buffer.getLine(buffer.baseY + row).getCell(rows[row].indexOf(marker));
    const actual = cell.isFgRGB() ? cell.getFgColor() : cell.isFgPalette() ? 'ansi:' + cell.getFgColor() : null;
    assert.equal(actual, color, name + ': wrong foreground at ' + marker);
  }
  for (const [marker, color] of expected.backgrounds ?? []) {
    const row = state.normal.split('\n').findIndex(line => line.includes(marker));
    assert.ok(row >= 0, name + ': missing row ' + marker);
    const line = terminal.buffer.normal.getLine(row);
    for (let col = 0; col < terminal.cols; col++) {
      const cell = line.getCell(col);
      assert.ok(color === null ? cell.isBgDefault() : cell.isBgRGB() && cell.getBgColor() === color,
        name + ': wrong background at ' + marker + ' column ' + col);
    }
  }
  let last = -1;
  for (const text of expected.normalOnce ?? []) {
    assert.equal(state.normal.split(text).length - 1, 1, `${name}: expected ${text} exactly once`);
    const position = state.normal.indexOf(text);
    assert.ok(position > last, `${name}: output order at ${text}`);
    last = position;
  }
  if (expected.spinner !== undefined) assert.equal(spinner.test(state.screen), expected.spinner, `${name}: spinner`);
  const active = terminal.buffer.active;
  if (expected.cursorAfter !== undefined) {
    const before = active.getLine(active.baseY + active.cursorY).translateToString(false, 0, active.cursorX);
    assert.equal(before, expected.cursorAfter, `${name}: cursor position within editor`);
  }
  if (expected.route !== undefined) {
    const line = active.getLine(active.baseY + active.cursorY);
    const cell = line.getCell(expected.cursorAfter.indexOf('>'));
    assert.equal(cell.getChars(), '>', name);
    if (expected.route === 'neutral') {
      assert.ok(cell.isFgDefault() && !cell.isBold(), name + ': expected neutral prompt');
    } else {
      const color = { shell: 2, agent: 6 }[expected.route];
      assert.ok(cell.isFgPalette() && cell.getFgColor() === color && cell.isBold(), name + ': wrong route');
    }
  }
  if (expected.suggestion !== undefined) {
    const rows = expected.suggestion.split('\n');
    for (const [offset, text] of rows.entries()) {
      const line = active.getLine(active.baseY + active.cursorY + offset);
      let column = offset === 0 ? active.cursorX : 0;
      assert.ok(line, name + ': missing suggestion row ' + offset);
      assert.equal(line.translateToString(true, column), text, name + ': suggestion row ' + offset);
      for (const char of text) {
        const cell = line.getCell(column);
        assert.equal(cell.getChars(), char, name);
        assert.ok(cell.isFgPalette() && cell.getFgColor() === 8, name + ': expected gray suggestion');
        column += cell.getWidth();
      }
    }
  }
  for (const marker of expected.cyan ?? []) {
    const buffer = terminal.buffer.normal;
    const row = state.normal.split('\n').findIndex(text => text.startsWith(marker));
    assert.ok(row >= 0, `${name}: missing notice ${marker}`);
    const line = buffer.getLine(row);
    for (let i = 0; i < marker.length; i++) {
      const cell = line.getCell(i);
      assert.ok(cell.isFgPalette() && cell.getFgColor() === 6, `${name}: expected cyan at column ${i}`);
      assert.ok(!cell.isBold() && !cell.isItalic(), `${name}: unexpected notice style`);
    }
  }
  for (const marker of expected.bold ?? []) {
    let found = false;
    for (let y = active.baseY; y < active.baseY + terminal.rows; y++) {
      const line = active.getLine(y);
      for (let x = 0; x < line.length; x++) {
        if (!line.translateToString(true, x).startsWith(marker)) continue;
        let text = '';
        for (let column = x; column < line.length && text.length < marker.length; column++) {
          const cell = line.getCell(column);
          if (cell.getWidth() === 0) continue;
          assert.ok(cell.isBold(), `${name}: ${marker} lost bold at column ${column}`);
          text += cell.getChars();
        }
        assert.equal(text, marker);
        found = true;
        break;
      }
    }
    assert.ok(found, `${name}: bold marker ${marker} is not visible`);
  }
}

async function write(terminal, bytes, fragmented) {
  if (!bytes.length) return;
  const sizes = fragmented ? [1, 2, 3, 7, 31, 1024] : [bytes.length];
  await new Promise(resolve => {
    let index = 0;
    for (let offset = 0; offset < bytes.length;) {
      const end = Math.min(bytes.length, offset + sizes[index++ % sizes.length]);
      terminal.write(bytes.subarray(offset, end), end === bytes.length ? resolve : undefined);
      offset = end;
    }
  });
}

export async function replay(trace, bytes, expected, options) {
  assert.equal(trace.version, 1, 'unsupported trace format');
  const terminal = new Terminal({
    rows: trace.rows, cols: trace.cols, scrollback: 20_000, allowProposedApi: true,
    scrollOnEraseInDisplay: options.scrollOnEraseInDisplay,
  });
  terminal.loadAddon(new Unicode11Addon());
  terminal.unicode.activeVersion = '11'; // VS Code's default, including emoji width.
  const marks = [];
  terminal.parser.registerOscHandler(133, value => {
    const buffer = terminal.buffer.active;
    const line = buffer.getLine(buffer.baseY + buffer.cursorY);
    marks.push({
      value, buffer: buffer.type, column: buffer.cursorX, row: buffer.baseY + buffer.cursorY,
      before: line.translateToString(false, 0, buffer.cursorX),
    });
    return true;
  });
  let checkpoint = 'initial';
  let mutations = 0;
  const process = async data => {
    if (options.mutation) {
      const source = options.mutation === 'ed2' ? homeErase : publishScroll;
      const replacement = options.mutation === 'ed2' ? '\x1b[2J\x1b[1;1H' : '\x1b[1S';
      // Latin-1 round-trips arbitrary PTY bytes; do not decode partial UTF-8 here.
      const raw = data.toString('latin1');
      mutations += raw.split(source).length - 1;
      data = Buffer.from(raw.replaceAll(source, replacement), 'latin1');
    }
    await write(terminal, data, options.fragmented);
  };
  try {
    let offset = 0;
    const seen = [];
    for (const event of trace.events) {
      assert.ok(Number.isInteger(event.offset) && event.offset >= offset && event.offset <= bytes.length, 'invalid trace offset');
      await process(bytes.subarray(offset, event.offset));
      offset = event.offset;
      if (event.type === 'resize') {
        terminal.resize(event.cols, event.rows);
      } else {
        assert.equal(event.type, 'checkpoint', 'unknown trace event');
        checkpoint = event.name;
        assert.ok(Object.hasOwn(expected, checkpoint), `unknown checkpoint ${checkpoint}`);
        seen.push(checkpoint);
        check(terminal, expected[checkpoint], checkpoint);
        const { osc133, promptOutput } = expected[checkpoint];
        if (promptOutput) {
          // Inspect the painted rows between the most recent prompt marks.
          // A correct sequence alone can still mark the wrong lines.
          const prompts = marks.filter(m => m.value === 'A' || m.value === 'P;k=i')
            .slice(-promptOutput.length - 1);
          assert.equal(prompts.length, promptOutput.length + 1, checkpoint + ': missing prompt');
          for (const [i, output] of promptOutput.entries()) {
            const actual = lines(terminal.buffer.normal, prompts[i].row + 1, prompts[i + 1].row);
            assert.equal(actual, output, checkpoint + ': output between prompts');
          }
        }
        if (osc133) {
          assert.deepEqual(marks.map(m => m.value), osc133, checkpoint + ': OSC 133 sequence');
          for (const { value, buffer, column, before } of marks) {
            assert.equal(buffer, 'normal', checkpoint + ': marker in alternate screen');
            if (value === 'B' || value === 'I') assert.match(before, /> $/u, checkpoint + ': input after prompt');
            else if (value === 'C') assert.ok(column > 0, checkpoint + ': output after command');
            else assert.equal(column, 0, checkpoint + ': prompt boundary');
          }
        }
      }
    }
    assert.deepEqual(seen, Object.keys(expected), 'missing or reordered checkpoints');
    await process(bytes.subarray(offset));
    check(terminal, expected[checkpoint], checkpoint);
    if (options.mutation) assert.ok(mutations > 0, 'regression mutation did not match the trace');
    return snapshot(terminal);
  } catch (error) {
    error.terminalState = { checkpoint, mutations, marks, ...snapshot(terminal) };
    throw error;
  } finally {
    terminal.dispose();
  }
}
