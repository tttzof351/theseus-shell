import { execFileSync } from 'node:child_process';

const colors = process.argv[2] === 'dark' ? {
  accent: '#94e2d5',
  bar: '#262638',
  line: '#44445c',
  shadow: '#141420',
  keycap: '#323249',
  border: '#656582',
  text: '#e2e5f2',
} : {
  accent: '#006d89',
  bar: '#f5f8fc',
  line: '#d5dfe9',
  shadow: '#cbd5e2',
  keycap: '#ffffff',
  border: '#9eafc1',
  text: '#34445b',
};

function caption(key, action) {
  const width = Math.max(74, key.length * 14 + 26);
  const label = key === '→'
    ? `<path d="M51 36 H75 M65 26 L75 36 L65 46" fill="none" stroke="${colors.accent}" stroke-width="3" stroke-linecap="round" stroke-linejoin="round"/>`
    : `<text x="${26 + width / 2}" y="43" font-family="Fira Code" font-size="22" font-weight="600" fill="${colors.accent}" text-anchor="middle">${key}</text>`;
  return `<svg xmlns="http://www.w3.org/2000/svg" width="1180" height="72" viewBox="0 0 1180 72">
    <rect width="1180" height="72" fill="${colors.bar}"/>
    <path d="M0 .5 H1180" stroke="${colors.line}"/>
    <rect x="26" y="17" width="${width}" height="42" rx="8" fill="${colors.shadow}"/>
    <rect x="26.5" y="15.5" width="${width - 1}" height="40" rx="7" fill="${colors.keycap}" stroke="${colors.border}"/>
    ${label}
    <text x="${44 + width}" y="44" font-family="Roboto" font-size="24" fill="${colors.text}">${action}</text>
  </svg>`;
}

export function addCaptions(height, sections) {
  const inputs = ['-i', 'demo.gif'];
  const filters = [`[0:v]format=rgb24,pad=1180:${height + 72}:0:0:color=${colors.bar}[base0]`];
  sections.forEach(([frame, key, action], i) => {
    const file = `caption-${i}.png`;
    execFileSync('rsvg-convert', ['-o', file], { input: caption(key, action) });
    inputs.push('-i', file);
    const next = sections[i + 1]?.[0];
    const enabled = next ? `between(n,${frame},${next - 1})` : `gte(n,${frame})`;
    filters.push(`[base${i}][${i + 1}:v]overlay=x=0:y=${height}:format=rgb:enable='${enabled}'[base${i + 1}]`);
  });
  filters.push(
    `[base${sections.length}]split[one][two]`,
    '[one]palettegen=stats_mode=diff[p]',
    '[two][p]paletteuse=dither=none:diff_mode=rectangle',
  );
  execFileSync('ffmpeg', [
    '-v', 'error', ...inputs, '-filter_complex', filters.join(';'), '-loop', '0', 'final.gif',
  ], { stdio: 'inherit' });
}
