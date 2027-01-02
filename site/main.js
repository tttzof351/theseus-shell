/* global demos */
const $ = selector => document.querySelector(selector);
const root = document.documentElement;
const catalog = $('#catalog');
const dialog = $('dialog');
const screens = document.querySelectorAll('.screen');
const pad = n => String(n).padStart(2, '0');
const demoHash = demo => '#demo/' + demo.id;
let index;

const links = demos.map((demo, i) => {
  const link = document.createElement('a');
  const number = document.createElement('span');
  number.textContent = pad(i + 1);
  link.href = demoHash(demo);
  link.append(number, demo.title);
  link.onclick = () => {
    catalog.open = false;
    $('summary').focus({ preventScroll: true });
  };
  $('#catalog nav').append(link);

  const step = document.createElement('a');
  step.href = demoHash(demo);
  step.title = demo.title;
  step.setAttribute('aria-label', demo.title);
  $('#steps').append(step);
  return [link, step];
});

function play() {
  const demo = demos[index];
  screens.forEach(screen => {
    const img = screen.querySelector('img');
    const suffix = screen.classList.contains('dark') ? '-dark' : '';
    img.width = demo.width;
    img.height = demo.height;
    img.alt = demo.alt;
    img.src = 'assets/' + demo.id + suffix + '.gif';
  });
}

function render(i) {
  index = i;
  const demo = demos[i];
  $('#position').textContent = pad(i + 1) + ' / ' + pad(demos.length);
  $('#demo-title').textContent = demo.title;
  $('#description').textContent = demo.description;
  $('#learn').href = 'https://github.com/tttzof351/theseus-shell/blob/master/docs/' + demo.doc;
  links.forEach((pair, j) => {
    for (const link of pair) {
      if (j === i) link.setAttribute('aria-current', 'true');
      else link.removeAttribute('aria-current');
    }
  });
  play();
}

function route() {
  const i = demos.findIndex(d => demoHash(d) === location.hash);
  if (i !== -1) {
    if (dialog.open) dialog.close();
    render(i);
    $('#demos').scrollIntoView();
  } else if (!location.hash || index === undefined) {
    render(0);
  }
}

$('#prev').onclick = () => { location.hash = demoHash(demos[(index + demos.length - 1) % demos.length]); };
$('#next').onclick = () => { location.hash = demoHash(demos[(index + 1) % demos.length]); };
$('#replay').onclick = play;
window.addEventListener('hashchange', route);
route();

document.addEventListener('click', event => {
  if (!catalog.contains(event.target)) catalog.open = false;
});
document.addEventListener('keydown', event => {
  if (event.key === 'Escape' && catalog.open) {
    catalog.open = false;
    $('summary').focus();
  }
});

screens.forEach(screen => {
  screen.onclick = () => {
    const recording = screen.querySelector('img');
    $('#zoom-label').textContent = demos[index].title + ' · ' + screen.querySelector('.chrome').textContent;
    $('dialog img').src = recording.src;
    $('dialog img').alt = recording.alt;
    dialog.showModal();
  };
});
$('dialog button').onclick = () => dialog.close();
dialog.onclick = event => {
  if (event.target === dialog) dialog.close();
};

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

let copyTimer;
$('#copy-command').onclick = async () => {
  const code = $('.command code');
  const label = $('#copy-command span');
  clearTimeout(copyTimer);
  try {
    await navigator.clipboard.writeText(code.textContent);
    label.textContent = 'Copied';
    $('#copy-command use').setAttribute('href', '#check');
  } catch {
    window.getSelection().selectAllChildren(code);
    label.textContent = 'Selected';
  }
  copyTimer = setTimeout(() => {
    label.textContent = 'Copy';
    $('#copy-command use').setAttribute('href', '#copy');
  }, 2200);
};
