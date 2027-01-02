const $ = selector => document.querySelector(selector);
const root = document.documentElement;

function setTheme(dark) {
  root.dataset.theme = dark ? 'dark' : 'light';
  $('#theme').setAttribute('aria-pressed', String(dark));
  $('#theme').title = dark ? 'Use light theme' : 'Use dark theme';
}
setTheme(root.dataset.theme === 'dark');
$('#theme').onclick = () => {
  setTheme(root.dataset.theme !== 'dark');
  try { localStorage.setItem('theseus-theme', root.dataset.theme); } catch {}
};

function enableCopy(button, code) {
  const label = button.querySelector('span');
  const icon = button.querySelector('use');
  let timer;
  button.onclick = async () => {
    clearTimeout(timer);
    try {
      await navigator.clipboard.writeText(code.textContent);
      label.textContent = 'Copied';
      icon.setAttribute('href', '#check');
    } catch {
      window.getSelection().selectAllChildren(code);
      label.textContent = 'Selected';
    }
    timer = setTimeout(() => {
      label.textContent = 'Copy';
      icon.setAttribute('href', '#copy');
    }, 2200);
  };
}
