"""Regression tests for documentation rendering and GitHub Pages paths."""

import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import articles
from check_links import check_links


class DocumentationTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.docs = self.root / "docs"
        self.docs.mkdir()
        self.routes = {"START.md": "docs/", "CONFIG.md": "docs/configuration/"}
        self.source = self.docs / "CONFIG.md"
        self.settings = patch.multiple(articles, ROOT=self.root, DOCS=self.docs)
        self.settings.start()
        self.addCleanup(self.settings.stop)

    def test_markdown_headings_search_and_code(self):
        self.source.write_text(
            "# Config\n\n## Use `xterm.js`\n\nFirst\nline.\n\n"
            "```sh\n# Not a heading\ncat <file>\n```\n\n"
            "## Use xterm.js\n\n| a | b |\n|---|---|\n| 1 | 2 |\n"
        )
        search = []
        headings, html = articles.render_article(self.source, self.routes, "../../", search)
        self.assertEqual([h[1] for h in headings], ["config", "use-xtermjs", "use-xtermjs-1"])
        self.assertIn("First line.", search[1]["text"])
        self.assertIn("cat &lt;file&gt;", html)
        self.assertIn("<table>", html)
        self.assertEqual(search[2]["href"], "docs/configuration/#use-xtermjs-1")

    def test_links_preserve_project_prefix(self):
        (self.root / "assets").mkdir()
        (self.root / "assets/demo.gif").touch()
        (self.root / "install.sh").touch()
        for source, target in [
            ("#heading", "#heading"),
            ("START.md#install", "../../docs/#install"),
            ("../assets/demo.gif", "../../assets/demo.gif"),
            ("../install.sh", articles.REPO + "/blob/master/install.sh"),
            ("https://example.com/", "https://example.com/"),
        ]:
            with self.subTest(source=source):
                self.assertEqual(articles.resolve_link(source, self.source, self.routes, "../../"), target)
        for link in ("MISSING.md", "../missing.rs"):
            with self.assertRaises(ValueError):
                articles.resolve_link(link, self.source, self.routes, "../../")

    def test_checks_links_from_gallery_and_search(self):
        (self.root / "index.html").write_text('<a href="docs/">Docs</a>')
        (self.docs / "index.html").write_text('<h1 id="start">Start</h1>')
        index = self.docs / "search.json"
        index.write_text('[{"href":"docs/#start"}]')
        check_links(self.root, [{"id": "demo", "doc": "docs/#start"}])
        with self.assertRaisesRegex(ValueError, "missing anchor"):
            check_links(self.root, [{"id": "demo", "doc": "docs/#typo"}])
        index.write_text('[{"href":"docs/unknown/"}]')
        with self.assertRaisesRegex(ValueError, "missing link target"):
            check_links(self.root, [])


if __name__ == "__main__":
    unittest.main()
