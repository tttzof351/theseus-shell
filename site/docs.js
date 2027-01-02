/* global $, enableCopy */
const menu = $('#menu-toggle');
const mobile = matchMedia('(max-width: 840px)');
function toggleMenu(open) {
  menu.hidden = !mobile.matches;
  menu.setAttribute('aria-expanded', String(open));
}
toggleMenu(false);
mobile.addEventListener('change', () => toggleMenu(false));
menu.onclick = () => toggleMenu(menu.getAttribute('aria-expanded') !== 'true');
const outline = $('.outline');
if (outline) {
  outline.id = 'outline';
  menu.setAttribute('aria-controls', 'doc-menu outline');
  outline.onclick = () => toggleMenu(false);
  const links = [...outline.querySelectorAll('a')];
  const headings = links.map(a => document.getElementById(decodeURIComponent(a.hash.slice(1))));
  let active;
  function highlight() {
    const current = links[headings.findLastIndex(h => h.getBoundingClientRect().top <= 60)];
    if (current === active) return;
    active?.removeAttribute('aria-current');
    active = current;
    if (!active) return;
    active.setAttribute('aria-current', 'location');
    if (active.offsetTop < outline.scrollTop || active.offsetTop + active.offsetHeight > outline.scrollTop + outline.clientHeight) {
      outline.scrollTop = active.offsetTop - outline.clientHeight / 2;
    }
  }
  window.addEventListener('scroll', highlight, {passive: true});
  highlight();
}

for (const pre of document.querySelectorAll('article pre')) {
  const code = pre.querySelector('code');
  const box = document.createElement('div');
  box.className = 'snippet';
  box.innerHTML = '<div class="bar"><span></span><button><svg viewBox="0 0 24 24"><use href="#copy"/></svg><span>Copy</span></button></div>';
  box.querySelector('span').textContent = code.className.replace('language-', '');
  pre.replaceWith(box);
  box.append(pre);
  enableCopy(box.querySelector('button'), code);
}

const search = $('#search');
const input = $('#search input');
const statusLine = $('#search [role="status"]');
const results = $('.results');
const siteRoot = $('.docs').dataset.root;
let sections;
function filter() {
  if (!sections) return;
  results.replaceChildren();
  const query = input.value.trim().toLowerCase();
  const words = query.split(/\s+/);
  const hits = sections.filter(s => words.every(w => s.body.includes(w)));
  const score = s => s.title.toLowerCase().includes(query) ? 0 : 1;
  hits.sort((a, b) => score(a) - score(b));
  statusLine.textContent = hits.length === 1 ? '1 matching section' : hits.length + ' matching sections';
  for (const hit of hits) {
    const link = document.createElement('a');
    link.href = siteRoot + hit.href;
    link.textContent = hit.page === hit.title ? hit.title : hit.page + ' / ' + hit.title;
    const snippet = document.createElement('small');
    const offset = Math.max(0, hit.text.toLowerCase().indexOf(words[0]) - 36);
    snippet.textContent = (offset ? '…' : '') + hit.text.slice(offset, offset + 110) + (hit.text.length > offset + 110 ? '…' : '');
    link.append(snippet);
    results.append(link);
  }
  results.scrollTop = 0;
}
async function openSearch() {
  search.showModal();
  input.select();
  if (!sections) {
    statusLine.textContent = 'Loading…';
    try {
      const response = await fetch(siteRoot + 'docs/search.json');
      if (!response.ok) throw Error(response.status);
      sections = await response.json();
      for (const s of sections) s.body = (s.title + ' ' + s.text).toLowerCase();
    } catch {
      statusLine.textContent = 'Could not load the search index. Close and reopen to retry.';
      return;
    }
  }
  filter();
}
$('#search-open').hidden = false;
$('#search-open').onclick = openSearch;
$('#search button').onclick = () => search.close();
results.onclick = () => { search.close(); toggleMenu(false); };
input.oninput = filter;
input.onkeydown = event => {
  if (event.key === 'Enter' && !event.isComposing) {
    event.preventDefault();
    results.querySelector('a')?.click();
  }
};
search.onkeydown = event => {
  if (event.key === 'Escape' && !event.isComposing) {
    event.preventDefault();
    search.close();
    return;
  }
  if (!['ArrowDown', 'ArrowUp'].includes(event.key)) return;
  event.preventDefault();
  const link = document.activeElement.closest('a');
  if (event.key === 'ArrowDown') (link ? link.nextElementSibling : results.firstElementChild)?.focus();
  else (link?.previousElementSibling || input).focus();
};
document.addEventListener('keydown', event => {
  if (event.key === '/' && !event.metaKey && !event.ctrlKey && !event.altKey && !search.open) {
    event.preventDefault();
    openSearch();
  }
});
