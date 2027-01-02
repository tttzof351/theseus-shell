"""Check static pages, fragment links, search results and dynamic gallery targets."""

import json
from html.parser import HTMLParser
from urllib.parse import unquote, urlsplit


class Page(HTMLParser):
    def __init__(self, file):
        super().__init__()
        self.ids = set()
        self.links = []
        self.feed(file.read_text(encoding="utf-8"))

    def handle_starttag(self, tag, attrs):
        for key, value in attrs:
            if key == "id":
                if value in self.ids:
                    raise ValueError(f"Duplicate id: {value}")
                self.ids.add(value)
            if key in ("href", "src") and value:
                self.links.append(value)


def check_links(out, demos):
    pages = {path: Page(path) for path in out.rglob("*.html")}
    home = pages[out / "index.html"]
    for demo in demos:
        home.links.append(demo["doc"])
        home.ids.add("demo/" + demo["id"])
    for item in json.loads((out / "docs/search.json").read_text(encoding="utf-8")):
        home.links.append(item["href"])
    for file, page in pages.items():
        for link in page.links:
            url = urlsplit(link)
            if url.scheme or url.netloc:
                continue
            path = (file.parent / unquote(url.path)).resolve() if url.path else file
            if path.is_dir():
                path /= "index.html"
            if not path.is_relative_to(out) or not path.is_file():
                raise ValueError(f"{file.relative_to(out)}: missing link target {link}")
            if url.fragment and path in pages and unquote(url.fragment) not in pages[path].ids:
                raise ValueError(f"{file.relative_to(out)}: missing anchor {link}")
