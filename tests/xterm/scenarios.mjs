const commands = (...codes) => ['A', 'B', ...codes.flatMap(code => ['C', `D;${code}`, 'A', 'B'])];
const running = [...commands(), 'C'];

const bashRows = Array.from({ length: 180 }, (_, i) => `BASH_ROW_${String(i).padStart(3, '0')}`);
const tableRows = Array.from({ length: 36 }, (_, i) => `TABLE_ROW_${String(i).padStart(3, '0')}`);
const tableOutput = [...bashRows, 'TABLE_REASONING', 'TABLE_INTRO', ...tableRows, 'TABLE_SUMMARY'];
const tablePreview = i => ({
  screenContains: [`TABLE_ROW_${String(i).padStart(3, '0')}`, 'KEPT_DRAFT'],
  normalOnce: bashRows,
  historyExcludes: ['TABLE_ROW_', 'KEPT_DRAFT'],
  cursorAfter: 'tester theseus-shell> KEPT_DRAFT',
  spinner: true,
});

const skillNotices = ['◆ Skills available: review, release', '◆ Skill activated: release', '◆ Skill read: review'];

function download(half, full, interrupted = false) {
  const meter = interrupted ? half : full;
  const returned = {
    cursorAfter: 'tester theseus-shell> ',
    screenContains: [meter],
    normalOnce: ['\n10000\n', 'BEGIN_BAR', meter],
    normalExcludes: [interrupted ? full : half],
  };
  return {
    half: { screenContains: ['BEGIN_BAR', half], normalExcludes: [full] },
    returned,
    next: { ...returned, normalOnce: [...returned.normalOnce, 'AFTER_DOWNLOAD'] },
  };
}

const numbers = '1\n2\n3\n4\n5\n6\n7\n8\n9\n10';
const ten = `seq 1 10\n${numbers}\n`;
const restoredInput = ['P;k=i', 'I'];
const afterSeq = [...running, ...restoredInput, 'D;0', 'A', 'B'];
const afterEcho = [...afterSeq, 'C', ...restoredInput, ...restoredInput, 'D;0', 'A', 'B'];
const afterResize = [...afterEcho, ...restoredInput, ...restoredInput, ...restoredInput];

const previousOutput = Array.from({ length: 50 }, (_, i) => i + 1).join('\n');
const draft = 'tester theseus-shell> echo RUN';
const suffix = 'абвгдежз'.repeat(10);
const suggestionChars = [...new Set(`Ж目录${suffix}終`)];
const preview = {
  size: [80, 24], cursorAfter: draft,
  suggestion: `Ж目录${suffix.slice(0, 45)}\n${suffix.slice(45)}終`,
  historyExcludes: suggestionChars, normalOnce: [previousOutput],
};
const noPreview = { normalExcludes: suggestionChars, normalOnce: [previousOutput] };

const themeAccents = (user, directory, command = user, border = directory) => [
  ['tester theseus-shell> /themes', user], ['theseus-shell> /themes', directory],
  ['/themes', command], ['╰─', border],
];
const darkUi = themeAccents(0x94E2D5, 0xF5C2E7);

export const scenarios = {
  themes: {
    groups: {
      screenContains: ['── Light themes ─', '── Dark themes ─'],
      foregrounds: [['Themes', null], ['Search:', null]],
    },
    pending: { foregrounds: [['Themes', null], ['Search:', null]] },
    preview: {
      screenContains: ['120 minutes'],
      foregrounds: [...darkUi, ['Themes', 0xE2E5F2], ['Search:', 0xE2E5F2], ['cargo test --locked', 0xE2E5F2]],
      screenExcludes: ['Light themes', 'Dark themes'],
      backgrounds: [['cargo test --locked', 0x403029], ['+ timeout = 120', 0x233249], ['120 minutes', 0x203732]],
      historyExcludes: ['120 minutes'],
    },
    ember: {
      foregrounds: [...themeAccents(0xFFC57A, 0xE7AB9A), ['Themes', 0xF0E5D4], ['Search:', 0xF0E5D4]],
      backgrounds: [['cargo test --locked', 0x483121]],
    },
    nebula: {
      foregrounds: [...themeAccents(0xD9A4FF, 0x83DDF9), ['Themes', 0xF1E7FF]],
      backgrounds: [
        ['Run the tests', 0x42274F], ['cargo test --locked', 0x49253D],
        ['+ timeout = 120', 0x282D55], ['120 minutes', 0x2C2248],
      ],
    },
    cancelled: {
      foregrounds: themeAccents('ansi:6', 'ansi:5', 'ansi:14', 'ansi:208'),
      screenExcludes: ['120 minutes'],
    },
    saved: {
      screenContains: ['Message backgrounds · 2/2', '> Dark'],
      backgrounds: [['Run the tests', 0x352E49], ['cargo test --locked', 0x403029], ['120 minutes', 0x203732]],
      normalExcludes: ['rgb:aaaa'],
    },
    messages: {
      screenContains: ['Message backgrounds · 2/2', '> Ocean'],
      foregrounds: [['Message backgrounds', 0xE2E5F2], ['cargo test --locked', 0xE2E5F2]],
      backgrounds: [
        ['Run the tests', 0x282F51], ['Checking the timeout', 0x0C3B41], ['cargo test --locked', 0x353441],
        ['+ timeout = 120', 0x103552], ['120 minutes', 0x0C3B41],
      ],
    },
    off: {
      backgrounds: [['Run the tests', 0x1E1E2E], ['cargo test --locked', 0x1E1E2E], ['120 minutes', 0x1E1E2E]],
    },
    mixed: {
      foregrounds: [['Message backgrounds', 0xF9FAFB], ['cargo test --locked', 0x202A34]],
      backgrounds: [['Run the tests', 0xF1E3E7], ['cargo test --locked', 0xF7E0C3], ['120 minutes', 0xE3EDDA]],
    },
    'ink-help': {
      bold: ['/exit', 'Inline autosuggestions from history', 'Ctrl+G'],
      foregrounds: [
        ['/exit', 0xF9FAFB], ['exit from shell', 0xF9FAFB],
        ['Inline autosuggestions from history', 0xF9FAFB], ['Ctrl+G', 0xF9FAFB],
        ['switch route', 0xF9FAFB], ['~/.theseus/logs', 0x70E6FF],
      ],
    },
    system: {
      foregrounds: [['Themes', null], ['Search:', null]],
      bold: ['Themes'],
    },
  },
  'local-commands-stream': {
    final: {
      normalOnce: ['START_STREAM', '> /status', 'llm calls', '> /mcp', 'No MCP servers configured.', '> /help', 'END_STREAM', 'DONE_SECOND'],
      spinner: false,
    },
  },
  'shell-during-tool': {
    final: {
      osc133: commands(0), spinner: false,
      normalOnce: ['TOOL_READY', 'local-listing', 'LOCAL_WAIT', 'TOOL_DONE', 'FINISHED_TOOL'],
    },
  },
  'vim-during-agent': {
    editing: {
      osc133: running, alternate: true, spinner: false,
      screenContains: ['LIVE_EDITOR_ONLY'], screenExcludes: ['DURING_VIM', 'AFTER_VIM'],
    },
    final: {
      osc133: commands(0), alternate: false, spinner: false,
      normalOnce: ['BEFORE_VIM', 'DURING_VIM', 'AFTER_VIM'],
      normalExcludes: ['LIVE_EDITOR'],
    },
  },
  'local-commands-tool': {
    final: {
      normalOnce: ['TOOL_START', '> /status', 'llm calls', 'TOOL_END', 'DONE_TOOL'],
      spinner: false,
    },
  },
  'followup-notify': {
    final: {
      normalOnce: ['JOB_READY', 'echo tests running', 'another question', 'ANSWER_DURING_JOB', '<JOB_DONE>', 'ALL_FINISHED'],
      spinner: false,
    },
  },
  'inline-suggestion-resize': {
    preview,
    narrow: {
      ...preview, size: [32, 24],
      // Only one cell remains after Ж. 目 needs two cells on the next row.
      suggestion: `Ж\n目录${suffix.slice(0, 28)}\n${suffix.slice(28, 60)}\n${suffix.slice(60)}終`,
    },
    wide: preview,
    hidden: { ...noPreview, cursorAfter: draft },
    restored: preview,
    submitted: { ...noPreview, screenContains: [draft + '\nRUN\n'], cursorAfter: 'tester theseus-shell> ' },
    scrolled: { ...noPreview, normalOnce: [previousOutput, draft + '\nRUN\n', 'seq 101 150\n101', '\n150\n'] },
  },
  'osc133-selection': {
    returned: { normalOnce: [ten], promptOutput: [numbers], osc133: afterSeq, cursorAfter: 'tester theseus-shell> ' },
    next: { normalOnce: [ten, 'echo AFTER\nAFTER'], promptOutput: [numbers, 'AFTER'], osc133: afterEcho, cursorAfter: 'tester theseus-shell> ' },
    resized: { size: [72, 20], normalOnce: [ten, 'echo AFTER\nAFTER'], promptOutput: [numbers, 'AFTER'], osc133: afterResize },
    history: {
      normalOnce: [ten, 'echo AFTER\nAFTER', 'seq 101 150\n101', '\n150\n'],
      promptOutput: [numbers, 'AFTER', Array.from({ length: 50 }, (_, i) => i + 101).join('\n')],
      osc133: [...afterResize, 'C', 'D;0', 'A', 'B'], cursorAfter: 'tester theseus-shell> ',
    },
  },
  curl: download('50.0%', '100.0%'),
  wget: download('50%', '100%'),
  'curl-interrupt': download('50.0%', '100.0%', true),
  'wget-interrupt': download('50%', '100%', true),
  'shell-interrupt': {
    interrupted: { osc133: commands(130), cursorAfter: 'tester theseus-shell> ', screenContains: ['y\ny'] },
    recovered: { osc133: commands(130, 0), cursorAfter: 'tester theseus-shell> ', normalOnce: ['SHELL_RECOVERED'] },
  },
  'command-routing': {
    shell: { cursorAfter: 'tester theseus-shell> echo hello', route: 'shell' },
    'forced-agent': { cursorAfter: 'tester theseus-shell [agent]> echo hello', route: 'agent' },
    agent: { cursorAfter: 'tester theseus-shell> покажи файлы', route: 'agent', normalOnce: ['AGENT_REPLY'] },
    'forced-shell': { cursorAfter: 'tester theseus-shell [shell]> find biggest file', route: 'shell' },
    special: { cursorAfter: 'tester theseus-shell> /help', route: 'neutral' },
    final: {
      cursorAfter: 'tester theseus-shell> ', route: 'neutral',
      normalOnce: ['AGENT_REPLY', 'AUTO_REPLY', 'FOUND_biggest', 'EXPLICIT_REPLY'],
    },
  },
  'hidden-route': {
    shell: { cursorAfter: 'tester theseus-shell> echo hello', route: 'neutral' },
    'forced-agent': { cursorAfter: 'tester theseus-shell [agent]> echo hello', route: 'agent' },
    agent: { cursorAfter: 'tester theseus-shell> покажи файлы', route: 'neutral' },
    final: {
      cursorAfter: 'tester theseus-shell> ', route: 'neutral',
      normalOnce: ['\nhello\n', 'AUTO_REPLY'], normalExcludes: ['[agent]', '[shell]'],
    },
  },
  'configured-prompt': {
    clean: { cursorAfter: 'tester repo git:(main)> ', bold: ['git:(main)'] },
    failed: { cursorAfter: 'tester repo git:(main) [✗ 1]> ' },
    dirty: {
      cursorAfter: 'tester repo git:(main*) [✗ 1]> ',
      normalOnce: ['git:(main) [✗ 1]> /ask write file', 'git:(main) [✗ 1]> touch new_file'],
      bold: ['git:(main*)', '[✗ 1]'],
    },
    narrow: { size: [28, 24], screenContains: ['tester repo git:(main*) …> e\ncho hi'], cursorAfter: 'cho hi' },
    final: { cursorAfter: 'tester theseus-shell> ' },
  },
  'external-editor': {
    opened: { osc133: commands(0), alternate: true, screenContains: ['echo ORIGINAL'] },
    edited: {
      osc133: commands(0),
      cursorAfter: "tester theseus-shell> printf 'EDITED_%s\\n' TEXT",
      normalExcludes: ['EDITED_TEXT', 'draft.txt', 'echo ORIGINAL'],
    },
    undo: {
      cursorAfter: 'tester theseus-shell> echo ORIGINA',
      screenContains: ['echo ORIGINAL'],
      normalExcludes: ['EDITED_', 'draft.txt'],
    },
    done: {
      cursorAfter: 'tester theseus-shell> ',
      screenContains: ['> echo ORIGINAL_OK\nORIGINAL_OK'],
      normalExcludes: ['EDITED_', 'draft.txt'],
    },
  },
  'last-argument': {
    inserted: {
      cursorAfter: "tester theseus-shell> echo 'Мои файлы/猫'",
      screenContains: ["> echo 'Мои файлы/猫'!"],
    },
    undone: {
      cursorAfter: 'tester theseus-shell> echo ',
      screenContains: ['> echo !'],
      screenExcludes: ['猫'],
    },
    done: {
      cursorAfter: 'tester theseus-shell> ',
      screenContains: ["> echo 'Мои файлы/猫'!\nМои файлы/猫!"],
    },
  },
  'editing-shortcuts': {
    cut: {
      cursorAfter: 'tester theseus-shell> echo путь/',
      normalExcludes: ['猫'],
    },
    undone: {
      cursorAfter: 'tester theseus-shell> echo путь/',
      screenContains: ['> echo путь/猫'],
    },
    restored: {
      cursorAfter: 'tester theseus-shell> echo путь/',
      screenContains: ['> echo путь/猫'],
      normalExcludes: ['TEMP', 'DRAFT'],
    },
    done: {
      cursorAfter: 'tester theseus-shell> ',
      screenContains: ['> echo путь/猫\nпуть/猫'],
      normalExcludes: ['TEMP', 'DRAFT'],
    },
  },
  'history-output': {
    menu: {
      screenContains: ['echo REMOTE', '✗ 1', 'Ctrl+O'],
      bold: ['> [shell] printf'],
      screenExcludes: ['echo AUTO', 'RESULT_GOOD'],
      historyExcludes: ['[shell]'],
    },
    preview: {
      screenContains: ['Output #3', 'RESULT_GOOD', 'Esc: back'],
      normalExcludes: ['[shell]', 'TOOL_ONLY', 'Enter: insert'],
      historyExcludes: ['Output #3'],
    },
    deleted: {
      screenContains: ['Output: result_good', '> [shell] printf'],
      normalExcludes: ['Delete #3', 'Output #3', 'echo REMOTE'],
    },
    inserted: {
      cursorAfter: "tester theseus-shell> printf 'RESULT_%s\\n' GOOD; false",
      normalExcludes: ['Command history', '[shell]', '[bash]', 'Output #', 'Delete #', 'TOOL_ONLY'],
    },
  },
  'history-search': {
    menu: {
      screenContains: ['Search: echo SE', 'Enter: insert'],
      bold: ['> [shell] echo SEARCH_TWO'],
      historyExcludes: ['[shell]'],
    },
    cancelled: {
      cursorAfter: 'tester theseus-shell> echo S',
      screenContains: ['> echo SE'],
      normalExcludes: ['Command history', '[shell]', 'No matches'],
    },
    selected: {
      screenContains: ['Search: SEARCH'],
      bold: ['> [shell] echo SEARCH_ONE'],
      historyExcludes: ['[shell]'],
    },
    inserted: {
      cursorAfter: 'tester theseus-shell> echo SEARCH_ONE',
      normalExcludes: ['Command history', '[shell]', 'Enter: insert'],
    },
    done: {
      cursorAfter: 'tester theseus-shell> ',
      screenContains: ['> echo SEARCH_ONE_EDIT\nSEARCH_ONE_EDIT'],
      normalExcludes: ['Command history', '[shell]', 'Enter: insert'],
    },
  },
  'inline-suggestion-cwd': {
    empty: { cursorAfter: 'tester theseus-shell> echo BUILD_', suggestion: '' },
    second: { cursorAfter: 'tester theseus-shell> echo BUILD_', suggestion: 'TWO' },
    first: { cursorAfter: 'tester theseus-shell> echo BUILD_', suggestion: 'ONE' },
  },
  'inline-suggestion': {
    preview: {
      cursorAfter: 'tester theseus-shell> echo FI',
      suggestion: 'RST 目录 LAST',
    },
    word: {
      cursorAfter: 'tester theseus-shell> echo FIRST',
      suggestion: ' 目录 LAST',
    },
    partial: {
      cursorAfter: 'tester theseus-shell> ',
      screenContains: ['> echo FIRST\nFIRST'],
      screenExcludes: ['目录 LAST'],
    },
    hidden: {
      cursorAfter: 'tester theseus-shell> echo FIRST ',
      screenExcludes: ['目录 LAST'],
    },
    accepted: { cursorAfter: 'tester theseus-shell> echo FIRST 目录 LAST' },
    done: {
      cursorAfter: 'tester theseus-shell> ',
      screenContains: ['> echo FIRST 目录 LAST\nFIRST 目录 LAST'],
    },
  },
  'completion-paths': {
    menu: {
      cursorAfter: 'tester theseus-shell> cat Мои\\ документы/',
      cyan: ['> Мои документы/Второй файл.txt'],
      screenContains: ['  Мои документы/Первый файл.txt'],
      historyExcludes: ['Мои документы/'],
    },
    filtered: {
      cursorAfter: 'tester theseus-shell> cat Мои\\ документы/П',
      cyan: ['> Мои документы/Первый файл.txt'],
      normalExcludes: ['Второй файл.txt'],
      historyExcludes: ['Мои документы/'],
    },
    accepted: {
      cursorAfter: 'tester theseus-shell> cat Мои\\ документы/Первый\\ файл.txt',
      normalExcludes: ['Мои документы/'],
    },
    emoji: {
      cursorAfter: 'tester theseus-shell> cat 📁\\ Projects/',
      screenContains: ['FIRST_OK'],
    },
    wide: { cursorAfter: 'tester theseus-shell> cat 📁\\ Projects/测试目录/資料\\ 1.txt' },
    done: {
      cursorAfter: 'tester theseus-shell> ',
      normalOnce: ['FIRST_OK', 'WIDE_OK'],
      normalExcludes: ['Мои документы/', 'SECOND_OK'],
    },
  },
  'completion-cd-current': {
    completed: {
      cursorAfter: 'tester theseus-shell> cd ~/Projects/theseus-shell/',
    },
    'from-home': {
      cursorAfter: 'tester euclid> cd ~/Projects/theseus-shell/',
    },
  },
  'completion-cd-history': {
    mixed: {
      cursorAfter: 'tester theseus-shell> cd okko',
      cyan: ['> okko-local/'],
      screenContains: ['~/Projects/okko-web/', '~/Projects/okko-air/'],
    },
    menu: {
      cursorAfter: 'tester theseus-shell> cd okko',
      cyan: ['> ~/Projects/okko-web/'],
      screenContains: ['~/Projects/okko-air/'],
      screenExcludes: ['okko-deleted'],
    },
    filtered: {
      cursorAfter: 'tester theseus-shell> cd okko-a',
      cyan: ['> ~/Projects/okko-air/'],
      screenExcludes: ['okko-web'],
    },
    accepted: {
      cursorAfter: 'tester theseus-shell> cd ~/Projects/okko-air/',
      normalExcludes: ['> ~/Projects/okko-air/', '> ~/Projects/okko-web/'],
    },
    entered: {
      cursorAfter: 'tester okko-web> ',
      normalOnce: ['cd ~/Projects/okko-web/'],
      normalExcludes: ['> ~/Projects/okko-air/', '> ~/Projects/okko-web/'],
    },
  },
  'completion-context': {
    scripts: {
      cursorAfter: 'tester theseus-shell> npm run build:',
      cyan: ['> build:dev'],
      screenContains: ['build:prod'],
      normalExcludes: ['touch forbidden'],
    },
    chosen: {
      cursorAfter: 'tester theseus-shell> npm run build:prod',
      normalExcludes: ['> build:dev', '> build:prod'],
    },
    done: { normalOnce: ['SCRIPT_build:prod'], cursorAfter: 'tester theseus-shell> ' },
    fuzzy: {
      cursorAfter: 'tester theseus-shell> make release-debug',
      normalExcludes: ['> build:dev', '> build:prod', 'touch forbidden'],
    },
  },
  'completion-filter': {
    direct: { cursorAfter: 'tester theseus-shell> ls drafts/' },
    filtered: {
      cursorAfter: 'tester theseus-shell> ls dr',
      cyan: ['> drafts/'],
      normalExcludes: ['> docs/'],
    },
    accepted: {
      cursorAfter: 'tester theseus-shell> ls drafts/',
      normalExcludes: ['> docs/', '> drafts/'],
    },
    nested: { cursorAfter: 'tester theseus-shell> ls drafts/nested/' },
  },
  completion: {
    menu: {
      cursorAfter: 'tester theseus-shell> git che',
      cyan: ['> checkout'],
      screenContains: ['cherry-pick'],
      historyExcludes: ['Switch branches', 'cherry-pick'],
    },
    cancelled: {
      cursorAfter: 'tester theseus-shell> git che',
      normalExcludes: ['Switch branches', 'cherry-pick'],
    },
    accepted: {
      cursorAfter: 'tester theseus-shell> git cherry-pick',
      normalExcludes: ['Switch branches'],
    },
    custom: {
      cursorAfter: 'tester theseus-shell> cargo custom-build',
      normalExcludes: ['Switch branches', '> cherry-pick'],
    },
  },
  litellm: {
    masked: {
      screenContains: ['LiteLLM API key: ****'],
      normalExcludes: ['sk-private-fixture'],
    },
    models: {
      screenContains: ['Select model (LiteLLM)', 'corp/alpha', 'corp/beta'],
      normalExcludes: ['sk-private-fixture'],
    },
    final: {
      cursorAfter: 'tester theseus-shell> ',
      normalExcludes: ['sk-private-fixture', 'sk-rotated-fixture', 'Select model (LiteLLM'],
    },
  },
  minimax: {
    masked: {
      screenContains: ['MiniMax M Plan API key: ****'],
      normalExcludes: ['sk-cp-hidden-fixture'],
    },
    final: {
      screenContains: ['MiniMax M Plan', 'MiniMax-M4', 'context tokens'],
      normalOnce: ['MiniMax M Plan activated · MiniMax-M4'],
      normalExcludes: ['sk-cp-hidden-fixture', 'Select model (MiniMax M Plan, cache)'],
      cursorAfter: 'tester theseus-shell> ', spinner: false,
    },
  },
  fireworks: {
    masked: {
      screenContains: ['Fireworks AI API key: ****'],
      normalExcludes: ['fw_fixture_hidden'],
    },
    models: {
      screenContains: ['Select model (Fireworks AI, cache)', 'new-model', 'kimi-k3p2-flash'],
      normalExcludes: ['fw_fixture_hidden'],
    },
    status: {
      screenContains: ['provider', 'Fireworks AI', 'kimi-k3p2-flash', 'context tokens'],
      normalExcludes: ['fw_fixture_hidden'],
    },
    final: {
      normalOnce: ['Fireworks AI activated · accounts/fireworks/models/kimi-k3p2-flash',
        'Fireworks AI activated · accounts/fireworks/models/glm-5p3-flash', 'Custom activated · test/model'],
      normalExcludes: ['fw_fixture_hidden', 'Select model (Fireworks AI, cache)'],
      cursorAfter: 'tester theseus-shell> ', spinner: false,
    },
  },
  'edit-preview': {
    final: {
      backgrounds: [
        ['/ask edit notes', 0xf2ebff], ['edit_file notes.txt', 0xffddcc], ['-before', 0xdeeffa], ['+after', 0xdeeffa],
        ['EDIT_REASONING', 0x302140], ['EDIT_COMPLETE', 0x162032],
      ],
      normalOnce: ['edit_file notes.txt', '-before', '+after', 'EDIT_COMPLETE'],
    },
  },
  'tool-output-lines': {
    running: {
      backgrounds: [['theseus-shell> printf', null], ['ROW_one', null]],
      screenContains: ['theseus-shell> printf', 'ROW_one', 'ROW_two', '…'],
      normalExcludes: ['ROW_three'], spinner: true,
    },
    final: {
      backgrounds: [['PREVIEW_DONE', null]],
      normalOnce: ['ROW_one', 'ROW_two', 'PREVIEW_DONE', 'USER_three'],
      normalExcludes: ['ROW_three'], spinner: false,
    },
  },
  'wrapped-tool-output': {
    running: {
      screenContains: ['ROW_START', 'MID_WAY', '…'],
      screenExcludes: ['END_OUTPUT'], spinner: true,
    },
    wide: {
      screenContains: ['ROW_START', 'MID_WAY', 'END_OUTPUT'],
      screenExcludes: ['…'], spinner: true,
    },
    final: {
      normalOnce: ['ROW_START', 'WRAP_DONE'],
      normalExcludes: ['MID_WAY', 'END_OUTPUT'], spinner: false,
    },
  },
  'agent-subshell': {
    final: {
      normalOnce: ['SESSION_READY', 'STATE_0_original_active', 'STATE_1_original_active', 'STATE_CHECKED', 'USER_original_active'],
      normalExcludes: ['__THESEUS_', '__theseus_rc', '/tmp/theseus-'],
      cursorAfter: 'tester theseus-shell> ', spinner: false,
    },
  },
  skills: {
    startup: {
      normalOnce: [skillNotices[0]],
      cyan: [skillNotices[0]],
      cursorAfter: 'tester theseus-shell> ', spinner: false,
    },
    picker: {
      screenContains: ['Available skills', '> review [project]\n    Check review comments', '    pull request.\n  release [global]'],
      spinner: false,
    },
    filtered: {
      screenContains: ['Search: missing\n> review [project]', '    pull request.\nEnter: select'],
      normalOnce: ['Enter: select'],
      screenExcludes: ['release [global]'],
    },
    empty: {
      screenContains: ['Search: missingxyz\n  No matches', 'Enter: select'],
      screenExcludes: ['review [project]', 'pull request.'],
      normalOnce: ['Enter: select'],
    },
    final: {
      normalOnce: [...skillNotices, 'REVIEW_DONE', 'SKILLS_FINISHED'],
      normalExcludes: ['read_file', 'BODY_', 'Available skills', 'Search: '],
      cyan: skillNotices,
      cursorAfter: 'tester theseus-shell> ', spinner: false,
    },
  },
  'custom-provider': {
    masked: {
      screenContains: ['Custom Bearer token', '****'],
      normalExcludes: ['hidden-custom-key'],
    },
    images: {
      screenContains: ['Does this model support images?', 'local/model', '> 2. No — Text only'],
      normalExcludes: ['hidden-custom-key'],
    },
    final: {
      normalOnce: ['Config cancelled', 'Custom activated · local/model', 'CUSTOM_LOCAL_OK'],
      normalExcludes: ['hidden-custom-key', 'Select model (Custom)'],
      cursorAfter: 'tester theseus-shell> ', spinner: false,
    },
  },
  'model-providers': {
    main: {
      screenContains: ['1. Select model — test/model', '2. Model providers — Custom', '3. Web search providers — None'],
    },
    'zai-models': {
      screenContains: ['Select model (Z.ai GLM Coding Plan, cache)', '> glm-from-catalog', 'glm-5.3-flash'],
      normalExcludes: ['abcdef01'],
    },
    'custom-models': {
      screenContains: ['Select model (Custom)', '> test/model (current)'],
    },
    final: {
      normalOnce: ['BEFORE_KEY_CHANGE', 'Config cancelled', 'Custom activated · test/model', 'AFTER_KEY_CHANGE'],
      normalExcludes: ['abcdef01', 'Use saved API key', 'glm-from-catalog'],
      cursorAfter: 'tester theseus-shell> ', spinner: false,
    },
  },
  'web-search': {
    'masked-key': {
      screenContains: ['https://app.tavily.com/', 'Tavily API key: ****'],
      normalExcludes: ['tvly-fixture-secret'],
    },
    'status-enabled': {
      screenContains: ['web search', 'enabled (Tavily)'],
    },
    'status-disabled': {
      screenContains: ['web search', 'disabled'],
      screenExcludes: ['enabled (Tavily)'],
    },
    final: {
      normalOnce: ['WEB_TURN_0', 'WebSearch enabled', 'WEB_TURN_1', 'WebSearch disabled', 'WEB_TURN_2'],
      normalExcludes: ['tvly-fixture-secret', 'mcp_discover'],
      cursorAfter: 'tester theseus-shell> ', spinner: false,
    },
  },
  'long-bash-table': {
    // The tail can be visible before the UI consumes BlockFinished. Earlier
    // rows are still a mutable preview then; check their publication below.
    'tool-tail': { osc133: running, screenContains: ['BASH_ROW_179'], normalOnce: ['BASH_ROW_179'], spinner: true },
    'table-preview-18': tablePreview(18),
    'table-preview-35': tablePreview(35),
    'table-complete': {
      osc133: commands(0),
      backgrounds: [
        ['/ask list files', null], ['theseus-shell> i=0', 0xfff0df], ['i=$((i+1))', 0xfff0df],
        ['BASH_ROW_000', 0xeaf3ff], ['BASH_ROW_179', 0xeaf3ff],
        ['TABLE_REASONING', 0xeaf8ee], ['TABLE_INTRO', 0xeaf8ee],
        ['TABLE_ROW_019', 0xeaf8ee], ['TABLE_SUMMARY', 0xeaf8ee], ['KEPT_DRAFT', null],
      ],
      screenContains: ['TABLE_SUMMARY', 'KEPT_DRAFT'], normalOnce: tableOutput,
      historyExcludes: ['KEPT_DRAFT'], cursorAfter: 'tester theseus-shell> KEPT_DRAFT', spinner: false,
    },
    final: {
      osc133: commands(0, 0),
      backgrounds: [['AFTER_TABLE', null]],
      normalOnce: [...tableOutput, 'AFTER_TABLE'], normalExcludes: ['KEPT_DRAFT'],
      cursorAfter: 'tester theseus-shell> ', spinner: false,
    },
  },
  'markdown-resize': {
    'unresolved-reference': { screenContains: ['[doc]'], spinner: true },
    'resolved-reference': {
      screenContains: ['LINK_TITLE (https://example.test/guide)', 'TABLE_界'],
      screenExcludes: ['[doc]'], spinner: true,
    },
    'narrow-preview': {
      backgrounds: [['UNICODE_界🙂', 0xeaf8ee], ['RESIZE_DRAFT', null]],
      osc133: running,
      size: [60, 18], screenContains: ['UNICODE_界🙂', 'RESIZE_DRAFT'],
      historyExcludes: ['RESIZE_DRAFT', 'UNICODE_'], bold: ['UNICODE_界🙂'],
      cursorAfter: 'tester theseus-shell> RESIZE_DRAFT', spinner: true,
    },
    final: {
      size: [90, 18], normalOnce: [
        'LINK_TITLE', 'https://example.test/guide', 'TABLE_界', 'TABLE_🙂',
        'CODE_MARKER', 'UNICODE_界🙂', 'AFTER_MARKDOWN',
      ], normalExcludes: ['[doc]'], cursorAfter: 'tester theseus-shell> ', spinner: false,
    },
  },
  'vim-handoff': {
    'vim-edit': { osc133: [...commands(0, 0, 0), 'C'], alternate: true, size: [60, 18], screenContains: ['VIM_SSE_TEXT'], spinner: false },
    'after-vim': {
      osc133: commands(0, 0, 0, 0),
      size: [90, 18], normalExcludes: ['VIM_SSE_TEXT'], cursorAfter: 'tester theseus-shell> ', spinner: false,
    },
    final: {
      osc133: commands(0, 0, 0, 0, 0, 0),
      normalOnce: ['SSE_BEFORE_LEASES', 'INPUT_IMMEDIATE', 'WRAPPED_START', 'WRAPPED_END', 'AFTER_VIM', 'SSE_AFTER_LEASES'],
      normalExcludes: ['VIM_SSE_TEXT'], bold: ['SSE_AFTER_LEASES'],
      cursorAfter: 'tester theseus-shell> ', spinner: false,
    },
  },
  ...Object.fromEntries(['cancel', 'provider', 'eof'].map(outcome => [`interruption-${outcome}`, {
    busy: {
      osc133: running,
      screenContains: ['PRESERVED_PREFIX', 'KEPT_DRAFT'], bold: ['PRESERVED_PREFIX'],
      historyExcludes: ['PRESERVED_PREFIX', 'KEPT_DRAFT'],
      cursorAfter: 'tester theseus-shell> KEPT_DRAFT', spinner: true,
    },
    interrupted: {
      screenContains: ['PRESERVED_PREFIX', 'KEPT_DRAFT', outcome === 'cancel' ? '[interrupted]' : '[failed:'],
      normalOnce: ['PRESERVED_PREFIX'], normalExcludes: ['LATE_REJECTED'],
      cursorAfter: 'tester theseus-shell> KEPT_DRAFT', spinner: false,
    },
    final: {
      // Discarding the retained draft starts a fresh prompt without executing it.
      osc133: [...commands(outcome === 'cancel' ? 130 : 1), ...commands(0)],
      normalOnce: ['PRESERVED_PREFIX', 'NEXT_RESPONSE'], normalExcludes: ['LATE_REJECTED'],
      bold: ['NEXT_RESPONSE'], cursorAfter: 'tester theseus-shell> ', spinner: false,
    },
  }])),
};
