"""Render repository Markdown into static pages and a section-level search index."""

import json
import re
from html import escape
from pathlib import Path
from string import Template
from urllib.parse import unquote, urlsplit

from markdown_it import MarkdownIt

SITE = Path(__file__).resolve().parent
ROOT = SITE.parent
DOCS = ROOT / "docs"
REPO = "https://github.com/tttzof351/theseus-shell"
MARKDOWN = MarkdownIt("commonmark", {"html": False}).enable("table")


def navigation():
    groups = json.loads((SITE / "navigation.json").read_text(encoding="utf-8"))
    routes = {}
    for items in groups.values():
        for name, slug, _ in items:
            if slug and not re.fullmatch(r"[a-z0-9-]+", slug):
                raise ValueError(f"Invalid documentation URL slug: {slug}")
            url = f"docs/{slug}/" if slug else "docs/"
            if name in routes or url in routes.values():
                raise ValueError(f"Duplicate documentation route for {name}")
            routes[name] = url
    documents = {str(p.relative_to(DOCS)) for p in DOCS.rglob("*.md")}
    if routes.keys() - documents:
        raise ValueError(f"Unknown documents: {sorted(routes.keys() - documents)}")
    missing = documents - routes.keys()
    if missing:
        raise ValueError(f"Add documents to site/navigation.json: {sorted(missing)}")
    return groups, routes


def resolve_link(href, source, routes, root):
    url = urlsplit(href)
    if url.scheme or url.netloc or not url.path:
        return href
    path = (source.parent / unquote(url.path)).resolve()
    relative = path.relative_to(ROOT)
    suffix = href[len(url.path):]
    if path.is_relative_to(DOCS) and path.suffix == ".md":
        name = str(path.relative_to(DOCS))
        if name not in routes:
            raise ValueError(f"{source.name}: unknown article {href}")
        return root + routes[name] + suffix
    if not path.exists():
        raise ValueError(f"{source.name}: missing repository file {href}")
    if path.is_file() and relative.parts[0] == "assets":
        return root + relative.as_posix() + suffix
    kind = "tree" if path.is_dir() else "blob"
    return f"{REPO}/{kind}/master/{relative.as_posix()}{suffix}"


def plain_text(token):
    if not token.children:
        return token.content
    return "".join(
        " " if child.type in ("softbreak", "hardbreak") else child.content
        for child in token.children
    )


def render_article(source, routes, root, search):
    tokens = MARKDOWN.parse(source.read_text(encoding="utf-8"))
    headings = []
    ids = set()
    for i, token in enumerate(tokens):
        if token.type == "heading_open":
            title = plain_text(tokens[i + 1])
            base = re.sub(r"[^\w -]", "", title.lower()).replace(" ", "-")
            anchor = base
            n = 0
            while anchor in ids:
                n += 1
                anchor = f"{base}-{n}"
            ids.add(anchor)
            token.attrSet("id", anchor)
            headings.append((token.tag, anchor, title))
            search.append({
                "page": headings[0][2],
                "title": title,
                "href": routes[str(source.relative_to(DOCS))] + "#" + anchor,
                "text": "",
            })
        if token.type == "inline":
            for child in token.children:
                if child.type in ("link_open", "image"):
                    key = "src" if child.type == "image" else "href"
                    child.attrSet(key, resolve_link(child.attrGet(key), source, routes, root))
        if headings and token.type in ("inline", "fence", "code_block"):
            if tokens[i - 1].type != "heading_open":
                search[-1]["text"] += " ".join(plain_text(token).split()) + " "
    if not headings or headings[0][0] != "h1":
        raise ValueError(f"{source.name} must start with a title")
    html = MARKDOWN.renderer.render(tokens, MARKDOWN.options, {})
    return headings, html


def render_navigation(groups, routes, name, root):
    links = []
    for group, items in groups.items():
        links.append(f'<p class="eyebrow">{escape(group)}</p>')
        for filename, _, label in items:
            current = ' aria-current="page"' if filename == name else ""
            links.append(f'<a href="{root}{routes[filename]}"{current}>{escape(label)}</a>')
    return "\n".join(links)


def render_outline(headings):
    if len(headings) < 2:
        return ""
    links = "".join(f'<a class="{tag}" href="#{anchor}">{escape(title)}</a>'
                    for tag, anchor, title in headings[1:])
    return f'<aside class="outline"><p class="eyebrow">On this page</p><nav aria-label="On this page">{links}</nav></aside>'


def build_articles(out, layout, groups, routes):
    article = Template((SITE / "templates/article.html").read_text(encoding="utf-8"))
    search = []
    pages = [(group, name, label) for group, items in groups.items() for name, _, label in items]
    for i, (group, name, label) in enumerate(pages):
        url = routes[name]
        root = "../" * url.count("/")
        headings, content = render_article(DOCS / name, routes, root, search)
        pagination = []
        for j, rel, direction in [(i - 1, "prev", "← Previous"), (i + 1, "next", "Next →")]:
            if 0 <= j < len(pages):
                _, adjacent, text = pages[j]
                pagination.append(f'<a rel="{rel}" href="{root}{routes[adjacent]}">'
                                  f'<span>{direction}</span>{escape(text)}</a>')
        body = article.substitute(
            root=root, group=escape(group), content=content,
            edit=f"{REPO}/edit/master/docs/{name}", pagination="".join(pagination),
            navigation=render_navigation(groups, routes, name, root),
            outline=render_outline(headings),
        )
        page = layout.substitute(
            root=root, title=escape(headings[0][2]) + " — Theseus Docs",
            description=escape(f"Theseus documentation — {label}"),
            resources=f'  <link rel="stylesheet" href="{root}docs.css">\n'
                      f'  <script src="{root}docs.js" defer></script>',
            content=body,
        )
        (out / url).mkdir(parents=True, exist_ok=True)
        (out / url / "index.html").write_text(page, encoding="utf-8")
    (out / "docs/search.json").write_text(json.dumps(search, ensure_ascii=False), encoding="utf-8")
