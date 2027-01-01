import { execFileSync } from 'node:child_process';

// First visible frame of each hint at the tape's 25 fps.
const sections = [
  [0, 'Tab', 'Complete a previously visited directory'],
  [66, 'Enter', 'Open the project'],
  [84, 'Tab', 'Show matching Git commands'],
  [138, 'Enter', 'Select checkout'],
  [169, 'Tab', 'Complete a local branch name'],
  [211, 'Enter', 'Switch branches'],
  [252, '→', 'Accept a command from this directory’s history'],
];

function caption(key, action) {
  const width = key === 'Enter' ? 96 : 74;
  const label = key === '→'
    ? '<path d="M51 36 H75 M65 26 L75 36 L65 46" fill="none" stroke="#94e2d5" stroke-width="3" stroke-linecap="round" stroke-linejoin="round"/>'
    : `<text x="${26 + width / 2}" y="43" font-family="Fira Code" font-size="22" font-weight="600" fill="#94e2d5" text-anchor="middle">${key}</text>`;
  return `<svg xmlns="http://www.w3.org/2000/svg" width="1180" height="72" viewBox="0 0 1180 72">
    <rect width="1180" height="72" fill="#181825"/>
    <path d="M0 .5 H1180" stroke="#38384c"/>
    <rect x="26" y="17" width="${width}" height="42" rx="8" fill="#11111b"/>
    <rect x="26.5" y="15.5" width="${width - 1}" height="40" rx="7" fill="#292c3e" stroke="#555b73"/>
    ${label}
    <text x="${44 + width}" y="44" font-family="Roboto" font-size="24" fill="#cdd6f4">${action}</text>
  </svg>`;
}

const inputs = ['-i', 'demo.gif'];
const filters = ['[0:v]format=rgb24,pad=1180:248:0:0:color=0x1e1e2e[base0]'];
sections.forEach(([frame, key, action], i) => {
  const file = `caption-${i}.png`;
  execFileSync('rsvg-convert', ['-o', file], { input: caption(key, action) });
  inputs.push('-i', file);
  const next = sections[i + 1]?.[0];
  const enabled = next ? `between(n,${frame},${next - 1})` : `gte(n,${frame})`;
  filters.push(`[base${i}][${i + 1}:v]overlay=x=0:y=176:format=rgb:enable='${enabled}'[base${i + 1}]`);
});
filters.push(
  `[base${sections.length}]split[one][two]`,
  '[one]palettegen=stats_mode=diff[p]',
  '[two][p]paletteuse=dither=none:diff_mode=rectangle',
);
execFileSync('ffmpeg', [
  '-v', 'error', ...inputs, '-filter_complex', filters.join(';'), '-loop', '0', 'final.gif',
], { stdio: 'inherit' });
