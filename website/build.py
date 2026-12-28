#!/usr/bin/env python3
"""Builds the HybridSlicer website (hybridslicer.de) into website/dist/ as plain static files.

The pages and their wording live here (pages.py), but what they show of the program comes
from the repository around this folder, so the site follows each release:

- the manual: docs/manual.md and its pictures in docs/manual/images/
- the full feature list and the install commands: README.md
- the changelog: every release-notes/vX.Y.Z.md, newest first, dated by its git tag
- the download links: the version in Cargo.toml and the file names release.yml gives
- the screenshots (docs/*.png) and the icons (assets/)

Every page exists in English (/) and German (/de/). It needs Python 3; Pillow, if present,
makes small WebP pictures, otherwise the PNG files are copied.

    python3 website/build.py                    # writes website/dist/
    python3 website/build.py --version 0.30.0   # links that release instead of Cargo.toml's

--version (or SITE_VERSION) names the newest published release, for a build that runs while
Cargo.toml already carries the next version: the download links and the changelog then stop
at that release. The deploy workflow passes the latest release on GitHub.
"""
import html
import json
import os
import re
import argparse
import shutil
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)  # the repository
SRC = os.path.join(HERE, "src")
DIST = os.path.join(HERE, "dist")
DOCS = os.path.join(ROOT, "docs")
sys.path.insert(0, HERE)

SITE_URL = "https://hybridslicer.de"
REPO = "https://github.com/Jorgen-VikingGod/HybridSlicer"
LANGS = ("en", "de")
LANG_NAMES = {"en": "English", "de": "Deutsch"}


def read(*path):
    with open(os.path.join(ROOT, *path), encoding="utf-8") as f:
        return f.read()


# ---------------------------------------------------------------- what the repository says
def cargo_version():
    """The program's version, from Cargo.toml."""
    return re.search(r'^version\s*=\s*"([^"]+)"', read("Cargo.toml"), re.M).group(1)


def downloads(version):
    """The release's files for each system, as release.yml and flatpak-bundle.yml name them:
    {system: [(label, url, pattern)]}. The pattern lets site.js swap in the newest release's
    file if GitHub already has a newer one than this build knows."""
    base = "%s/releases/download/v%s/" % (REPO, version)
    name = base + "hybridslicer-%s-" % version
    return {
        "windows": [("MSI", name + "windows-x64.msi", r"windows-x64\.msi$")],
        "macos": [("Apple silicon", name + "macos-aarch64.dmg", r"macos-aarch64\.dmg$"),
                  ("Intel", name + "macos-x86_64.dmg", r"macos-x86_64\.dmg$")],
        "linux": [("AppImage", name + "linux-x86_64.AppImage", r"x86_64\.AppImage$"),
                  ("DEB", name + "linux-x86_64.deb", r"x86_64\.deb$"),
                  ("Flatpak", base + "HybridSlicer-%s-x86_64.flatpak" % version, r"\.flatpak$")],
    }


def tag_dates():
    """The day each release was tagged, from git ({"v0.30.0": "2026-12-06"}); empty without git."""
    try:
        out = subprocess.run(["git", "-C", ROOT, "for-each-ref", "--format=%(refname:short) %(creatordate:short)", "refs/tags"],
                             capture_output=True, text=True, check=True).stdout
    except (OSError, subprocess.CalledProcessError):
        return {}
    return dict(line.split(" ", 1) for line in out.splitlines() if " " in line)


def release_notes():
    """Every release's notes, newest first: [(version, date or "", markdown)]."""
    found = []
    for f in os.listdir(os.path.join(ROOT, "release-notes")):
        m = re.match(r"^v(\d+)\.(\d+)\.(\d+)\.md$", f)
        if m:
            found.append((tuple(int(x) for x in m.groups()), f))
    dates = tag_dates()
    out = []
    for v, f in sorted(found, reverse=True):
        version = "%d.%d.%d" % v
        out.append((version, dates.get("v" + version, ""), read("release-notes", f)))
    return out


def readme():
    """The parts of README.md the site shows: the feature lists (each <details> block under
    "## Features", as (title, markdown)), and the commands and key fingerprint under "## Download"."""
    text = read("README.md")

    def section(name):
        m = re.search(r"^## %s\n(.*?)(?=^## )" % re.escape(name), text, re.M | re.S)
        assert m, "README.md has no section " + name
        return m.group(1)

    features = [(m.group(1), m.group(2).strip()) for m in
                re.finditer(r"<details>\s*<summary><b>(.+?)</b></summary>(.*?)</details>", section("Features"), re.S)]
    download = section("Download")
    blocks = re.findall(r"```bash\n(.*?)```", download, re.S)

    def block(word):
        hits = [b.strip() for b in blocks if word in b]
        assert hits, "README.md's Download section has no command with " + word
        return hits[0]

    return {
        "features": features,
        "apt": block("apt install"),
        "flatpak": block("flatpak install"),
        "verify": block("gpg --verify"),
        "fingerprint": re.search(r"fingerprint is\s*`([^`]+)`", download).group(1),
    }


class Ctx:
    """What a page template needs: its language and a translator."""

    def __init__(self, lang, path):
        self.lang = lang
        self.path = path  # language-neutral path, e.g. "/about/"

    def t(self, en, de):
        return en if self.lang == "en" else de

    def url(self, path):
        """A site path in this page's language ("/about/" -> "/de/about/")."""
        if path.startswith(("http", "mailto:")):
            return path
        if self.lang == "en":
            return path
        if path.startswith("/#"):
            return "/de/" + path[1:]
        return "/de" + path


# ---------------------------------------------------------------- icons
ICONS = {
    "github": '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 .5a12 12 0 0 0-3.8 23.4c.6.1.8-.3.8-.6v-2.1c-3.3.7-4-1.6-4-1.6-.6-1.4-1.4-1.8-1.4-1.8-1.1-.7.1-.7.1-.7 1.2.1 1.8 1.2 1.8 1.2 1.1 1.8 2.8 1.3 3.5 1 .1-.8.4-1.3.8-1.6-2.7-.3-5.5-1.3-5.5-5.9 0-1.3.5-2.4 1.2-3.2-.1-.3-.5-1.5.1-3.2 0 0 1-.3 3.3 1.2a11.5 11.5 0 0 1 6 0C17.3 4.7 18.3 5 18.3 5c.7 1.7.2 2.9.1 3.2.8.8 1.2 1.9 1.2 3.2 0 4.6-2.8 5.6-5.5 5.9.4.4.8 1.1.8 2.2v3.3c0 .3.2.7.8.6A12 12 0 0 0 12 .5Z"/></svg>',
    "coffee": '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M4 5h13v2h1.5A3.5 3.5 0 0 1 22 10.5 3.5 3.5 0 0 1 18.5 14H17a6 6 0 0 1-6 5H10a6 6 0 0 1-6-6V5Zm13 7h1.5a1.5 1.5 0 0 0 0-3H17v3ZM3 21h16v1.5H3V21Z"/></svg>',
    "windows": '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M2 4.3 9.8 3.2v7.5H2V4.3Zm0 15.4 7.8 1.1v-7.4H2v6.3Zm8.7 1.2L22 22.5v-9.1H10.7v7.5ZM10.7 3.1v7.6H22V1.5L10.7 3.1Z"/></svg>',
    "apple": '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M16.4 12.6c0-2.5 2-3.7 2.1-3.8a4.6 4.6 0 0 0-3.6-2c-1.5-.2-3 .9-3.8.9s-2-.9-3.3-.8a4.9 4.9 0 0 0-4.1 2.5c-1.8 3-.5 7.6 1.3 10.1.8 1.2 1.8 2.6 3.1 2.6 1.3-.1 1.7-.8 3.3-.8s2 .8 3.3.8c1.4 0 2.3-1.3 3.1-2.5a11 11 0 0 0 1.4-2.9 4.5 4.5 0 0 1-2.8-4.1ZM14 5.3A4.4 4.4 0 0 0 15 2a4.6 4.6 0 0 0-3 1.5 4.2 4.2 0 0 0-1 3.2c1.1.1 2.3-.6 3-1.4Z"/></svg>',
    "linux": '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12.5 2c-2.6 0-3.7 2.1-3.6 4.6 0 1.2.2 2-.6 3.4-.9 1.5-2.7 3.6-2.9 6.3-.1 1 .1 1.9.6 2.6-.6.4-1.7.5-2.2 1.1-.4.6.1 1.4 1 1.6 1.4.4 2.7.2 3.7.8 1.1.6 2.1.7 2.9.2.5-.3.7-.8.8-1.2 1.3 0 2.7 0 3.6.1.2.6.6 1 1.2 1.2 1.1.3 2.2-.3 3-1.1.8-.8 2.2-1 2.6-1.8.3-.7-.4-1.3-1-1.9.4-1.4-.3-3.3-1.3-4.7-1.1-1.5-2.3-2.8-2.5-4.7-.2-2.2.2-6.5-4.3-6.5Zm-1.4 4.3c.5 0 .8.6.8 1.3-.2-.1-.5-.2-.7-.2 0-.3-.1-.5-.3-.5-.3 0-.4.4-.3.8l-.4.2c-.2-.8.2-1.6.9-1.6Zm2.6 0c.8 0 1.2.9 1 1.8l-.5-.1c.1-.5-.1-.9-.4-.9-.3 0-.5.3-.5.7l-.6-.2c0-.7.3-1.3 1-1.3Zm-1.2 2.1c.6 0 1.8.4 2 .6.1.1.1.3-.1.4-.6.4-1.3.9-2 .9-.7 0-1.3-.5-1.8-.9-.1-.1-.1-.3 0-.4.5-.3 1.3-.6 1.9-.6Z"/></svg>',
    "bug": '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 4a4 4 0 0 1 3.5 2H17l1.6-1.6L20 5.8 18.4 7.4c.4.8.6 1.7.6 2.6h2v2h-2v1c0 .7-.1 1.3-.3 1.9l2 2-1.4 1.4-1.6-1.6A6.9 6.9 0 0 1 12 20a6.9 6.9 0 0 1-5.7-3.3l-1.6 1.6-1.4-1.4 2-2A6 6 0 0 1 5 13v-1H3v-2h2c0-.9.2-1.8.6-2.6L4 5.8l1.4-1.4L7 6h1.5A4 4 0 0 1 12 4Z"/></svg>',
    "bulb": '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 2a7 7 0 0 0-4 12.7V17a1 1 0 0 0 1 1h6a1 1 0 0 0 1-1v-2.3A7 7 0 0 0 12 2ZM9 20h6v1a1 1 0 0 1-1 1h-4a1 1 0 0 1-1-1v-1Z"/></svg>',
    "book": '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M4 3h7a3 3 0 0 1 2 .8A3 3 0 0 1 15 3h5a1 1 0 0 1 1 1v15a1 1 0 0 1-1 1h-6a2 2 0 0 0-2 2h-1a2 2 0 0 0-2-2H4a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1Z"/></svg>',
    "globe": '<svg class="icon-globe" viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3a14 14 0 0 1 0 18M12 3a14 14 0 0 0 0 18"/></svg>',
    "translate": '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M3 5h10v2h-2.2a14 14 0 0 1-2.4 5.3c.9.9 1.9 1.6 3 2.1l-.8 1.9a14 14 0 0 1-3.6-2.5A14 14 0 0 1 3.4 16L2.6 14a12 12 0 0 0 3.5-2 13 13 0 0 1-2-3.8h2.1c.4 1 .9 1.9 1.4 2.6.8-1.1 1.4-2.4 1.7-3.8H3V5Zm4-3h2v3H7V2Zm9 8h2l4.5 12h-2.2l-1-3h-4.6l-1 3h-2.2L16 10Zm1 2.8L15.4 17h3.2L17 12.8Z"/></svg>',
    "shield": '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 2 4 5v6c0 5 3.4 9.4 8 11 4.6-1.6 8-6 8-11V5l-8-3Z"/></svg>',
    "star": '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="m12 2 3 6.6 7.2.8-5.4 4.9 1.5 7.1L12 17.8l-6.3 3.6 1.5-7.1L1.8 9.4 9 8.6 12 2Z"/></svg>',
    "scale": '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M11 3h2v2h6l-3 7a3 3 0 0 0 6 0l-3-7h1V3h-7V2h-2v1H4v2h1l-3 7a3 3 0 0 0 6 0L5 5h6v14H7v2h10v-2h-4V5Z"/></svg>',
    "caret": '<svg class="icon-caret" viewBox="0 0 24 24" aria-hidden="true"><path d="m6 9 6 6 6-6"/></svg>',
    "moon": '<svg class="icon-moon" viewBox="0 0 24 24" aria-hidden="true"><path d="M21 12.8A9 9 0 1 1 11.2 3a7 7 0 0 0 9.8 9.8Z"/></svg>',
    "sun": '<svg class="icon-sun" viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="4"/><path d="M12 2v2M12 20v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2 12h2M20 12h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4"/></svg>',
    "menu": '<svg width="24" height="24" viewBox="0 0 24 24" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M4 7h16M4 12h16M4 17h16"/></svg>',
    "close": '<svg width="22" height="22" viewBox="0 0 24 24" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M6 6l12 12M18 6 6 18"/></svg>',
    "search": '<svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="11" cy="11" r="7"/><path d="m20 20-3.5-3.5"/></svg>',
    "layers": '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="m12 3 10 5-10 5L2 8l10-5Zm-7.8 9L12 16l7.8-4 2.2 1.1L12 18 2 13.1 4.2 12Zm0 4L12 20l7.8-4 2.2 1.1L12 22 2 17.1 4.2 16Z"/></svg>',
}


def icon(name):
    return ICONS[name]


# ---------------------------------------------------------------- shared parts
def nav_items(c):
    return [
        ("/#features", c.t("Features", "Funktionen")),
        ("/about/", c.t("About", "Über")),
        ("/wiki/", "Wiki"),
        ("/changelog/", c.t("Changelog", "Änderungen")),
        ("/contact/", c.t("Contact", "Kontakt")),
        ("/partner-program/", c.t("Partner Program", "Partnerprogramm")),
    ]


def lang_links(c):
    out = []
    for l in LANGS:
        href = c.path if l == "en" else "/de" + c.path
        out.append((l, href))
    return out


def header(c):
    links = "".join(
        '<a href="%s"%s>%s</a>' % (c.url(h), ' class="is-active" aria-current="page"' if h == c.path else "", n)
        for h, n in nav_items(c)
    )
    mlinks = "".join(
        '<a class="nav-link%s" href="%s">%s</a>' % (" is-active" if h == c.path else "", c.url(h), n)
        for h, n in nav_items(c)
    )
    langs = "".join(
        '<li><a href="%s" hreflang="%s" lang="%s" data-lang-link="%s"%s>%s</a></li>'
        % (href, l, l, l, ' aria-current="true"' if l == c.lang else "", LANG_NAMES[l])
        for l, href in lang_links(c)
    )
    mlangs = "".join(
        '<a href="%s" hreflang="%s" lang="%s" data-lang-link="%s"%s>%s</a>'
        % (href, l, l, l, ' aria-current="true"' if l == c.lang else "", LANG_NAMES[l])
        for l, href in lang_links(c)
    )
    dl = c.t("Download", "Download")
    return f"""<a class="skip-link" href="#main">{c.t("Skip to content", "Zum Inhalt springen")}</a>
<div class="navbar_container">
  <nav class="navbar" aria-label="{c.t("Main", "Hauptmenü")}">
    <div class="navbar_content">
      <div class="navbar_brand"><a href="{c.url('/')}"><img src="/assets/icon-64.png" alt="" width="30" height="30"><span class="brand-name">HybridSlicer</span><span class="official-badge">{c.t("Official", "Offiziell")}</span></a></div>
      <div class="navbar_links">{links}</div>
      <div class="lang-switcher">
        <button class="icon-btn lang-toggle" type="button" aria-haspopup="true" aria-expanded="false" aria-label="{c.t("Change language", "Sprache wechseln")}">{icon("globe")}{icon("caret")}</button>
        <ul class="lang-menu" hidden>{langs}</ul>
      </div>
      <button class="icon-btn theme-toggle" type="button" data-theme-toggle aria-label="{c.t("Switch theme", "Hell oder dunkel")}">{icon("moon")}{icon("sun")}</button>
      <a class="btn btn-primary" href="{c.url('/#download')}">{dl}</a>
      <button class="menu-btn" type="button" aria-expanded="false" aria-controls="mobile-menu" aria-label="{c.t("Open menu", "Menü öffnen")}">{icon("menu")}</button>
    </div>
  </nav>
</div>
<div class="mobile-menu" id="mobile-menu" aria-hidden="true">
  <button class="close-btn" type="button" aria-label="{c.t("Close menu", "Menü schließen")}">{icon("close")}</button>
  {mlinks}
  <div class="mm-small">{mlangs}<button type="button" data-theme-toggle>{icon("moon")}{icon("sun")}<span>{c.t("Switch theme", "Hell oder dunkel")}</span></button></div>
  <a class="btn btn-primary" href="{c.url('/#download')}">{dl}</a>
</div>"""


def footer(c):
    def col(title, items):
        lis = "".join('<li><a href="%s">%s</a></li>' % (c.url(h), n) for h, n in items)
        return f'<div class="footer-col"><h4>{title}</h4><ul>{lis}</ul></div>'

    return f"""<footer class="footer">
  <div class="container">
    <div class="footer-grid">
      <div class="footer-brand">
        <div class="brand-row"><img src="/assets/icon-64.png" alt="" width="34" height="34">HybridSlicer</div>
        <p>{c.t("The free, open-source slicer for filament and resin 3D printers. Made by Jürgen Könnemann and contributors.", "Der freie Open-Source-Slicer für Filament- und Resin-3D-Drucker. Von Jürgen Könnemann und Mitwirkenden.")}</p>
        <div class="footer-domains">{c.t("official places", "offizielle Adressen")}<br><a href="{SITE_URL}">hybridslicer.de</a><br><a href="{REPO}">github.com/Jorgen-VikingGod</a></div>
      </div>
      {col(c.t("Product", "Produkt"), [("/#download", "Download"), ("/#features", c.t("Features", "Funktionen")), ("/wiki/", c.t("Manual", "Handbuch")), ("/changelog/", c.t("Changelog", "Änderungen"))])}
      {col(c.t("Resources", "Ressourcen"), [("/wiki/", "Wiki"), (REPO, c.t("Source code", "Quellcode")), (REPO + "/releases", c.t("Releases on GitHub", "Versionen auf GitHub")), (REPO + "/issues/new", c.t("Report a bug", "Fehler melden"))])}
      {col(c.t("Community", "Community"), [(REPO + "/issues", c.t("Ideas & issues", "Ideen & Fehler")), ("https://buymeacoffee.com/jorgenvikinggod", c.t("Support the project", "Projekt unterstützen")), ("/about/", c.t("About the project", "Über das Projekt")), ("/contact/", c.t("Contact", "Kontakt"))])}
    </div>
    <div class="footer-bottom">
      <span>© 2026 HybridSlicer · {c.t("Open source under MIT or Apache-2.0", "Open Source unter MIT oder Apache-2.0")}</span>
      <div class="footer-legal"><a href="{c.url('/impressum/')}">Impressum</a><a href="{c.url('/privacy/')}">{c.t("Privacy Policy", "Datenschutz")}</a></div>
      <div class="footer-social"><a href="{REPO}" aria-label="GitHub">{icon("github")}</a><a href="https://buymeacoffee.com/jorgenvikinggod" aria-label="Buy me a coffee">{icon("coffee")}</a></div>
    </div>
  </div>
</footer>"""


HEAD_SCRIPT = """(function(){var d=document.documentElement;d.className+=' js';var t=null;try{t=localStorage.getItem('theme')}catch(e){}
if(!t){t=window.matchMedia&&matchMedia('(prefers-color-scheme: dark)').matches?'dark':'light'}d.setAttribute('data-theme',t);
%s})();"""

# First visit to an English page from a German-speaking browser: offer the German page.
LANG_REDIRECT = """try{if(!localStorage.getItem('lang')&&/^de\\b/i.test(navigator.language||'')){localStorage.setItem('lang','de');location.replace('/de'+location.pathname+location.hash)}}catch(e){}"""


def page(c, title, description, body, chrome=True, extra_head=""):
    alts = "".join(
        '<link rel="alternate" hreflang="%s" href="%s%s">' % (l, SITE_URL, href) for l, href in lang_links(c)
    ) + '<link rel="alternate" hreflang="x-default" href="%s%s">' % (SITE_URL, c.path)
    canonical = SITE_URL + (c.path if c.lang == "en" else "/de" + c.path)
    script = HEAD_SCRIPT % (LANG_REDIRECT if c.lang == "en" else "")
    inner = (header(c) + '\n<main id="main">' + body + "</main>\n" + footer(c)) if chrome else body
    return f"""<!doctype html>
<html lang="{c.lang}">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{html.escape(title)}</title>
<meta name="description" content="{html.escape(description)}">
<link rel="canonical" href="{canonical}">
{alts}
<meta property="og:type" content="website">
<meta property="og:title" content="{html.escape(title)}">
<meta property="og:description" content="{html.escape(description)}">
<meta property="og:image" content="{SITE_URL}/assets/og.png">
<meta property="og:url" content="{canonical}">
<meta name="theme-color" content="#111318" media="(prefers-color-scheme: dark)">
<meta name="theme-color" content="#f4f6f8" media="(prefers-color-scheme: light)">
<link rel="icon" type="image/png" sizes="32x32" href="/assets/icon-32.png">
<link rel="apple-touch-icon" href="/assets/icon-180.png">
<link rel="preload" href="/fonts/archivo.woff2" as="font" type="font/woff2" crossorigin>
<link rel="preload" href="/fonts/plex-sans.woff2" as="font" type="font/woff2" crossorigin>
<script>{script}</script>
<link rel="stylesheet" href="/site.css?v={VERSION}">
{extra_head}
</head>
<body>
{inner}
<script src="/site.js?v={VERSION}" defer></script>
</body>
</html>
"""


# ---------------------------------------------------------------- markdown (for the manual)
def slugify(text, seen):
    s = re.sub(r"<[^>]+>", "", text).strip().lower()
    s = re.sub(r"[^\w\- ]", "", s, flags=re.UNICODE).replace(" ", "-")
    base, n = s, 1
    while s in seen:
        s = "%s-%d" % (base, n)
        n += 1
    seen.add(s)
    return s


def picture(alt, src, image_map):
    w, h, url = image_map.get(os.path.basename(src), (1400, 875, src))
    return '<img src="%s" alt="%s" width="%d" height="%d" loading="lazy" decoding="async">' % (url, html.escape(alt), w, h)


def inline(text, image_map=None):
    """Bold, italics, code and links, and pictures when `image_map` is given."""
    codes = []

    def keep_code(m):
        codes.append("<code>%s</code>" % html.escape(m.group(1)))
        return "\x00%d\x00" % (len(codes) - 1)

    def keep_picture(m):
        codes.append(picture(m.group(1), m.group(2), image_map))
        return "\x00%d\x00" % (len(codes) - 1)

    text = re.sub(r"`([^`]+)`", keep_code, text)
    if image_map is not None:
        text = re.sub(r"!\[([^\]]*)\]\(([^)\s]+)\)", keep_picture, text)
    text = html.escape(text, quote=False)

    def link(m):
        label, href = m.group(1), m.group(2)
        manual = re.match(r"^(?:docs/)?manual\.md(#.*)?$", href)
        if manual:
            href = "/wiki/" + (manual.group(1) or "")  # the manual is on this site
        elif href.startswith("#") or href.startswith("http"):
            pass
        elif href.startswith("docs/") or "/" in href or "." in href:
            href = REPO + "/blob/main/" + (href if not href.startswith("manual") else "docs/" + href)
        return '<a href="%s">%s</a>' % (href, label)

    text = re.sub(r"\[([^\]]+)\]\(([^)\s]+)\)", link, text)
    text = re.sub(r"\*\*(.+?)\*\*", r"<strong>\1</strong>", text)
    text = re.sub(r"(?<![\w*])\*(?!\s)(.+?)(?<!\s)\*(?![\w*])", r"<em>\1</em>", text)
    text = re.sub(r"(?<![\w])_(?!\s)(.+?)(?<!\s)_(?![\w])", r"<em>\1</em>", text)
    return re.sub(r"\x00(\d+)\x00", lambda m: codes[int(m.group(1))], text)


def markdown(md, image_map, seen=None):
    """A small Markdown reader for the manual, the README's feature lists and the release
    notes: headings, paragraphs, nested lists, tables, block quotes, code blocks and pictures.
    Returns (html, headings). Pass one `seen` set to documents that share a page, so their
    heading ids stay unique."""
    lines = md.split("\n")
    out, heads = [], []
    seen = set() if seen is None else seen
    i = 0

    def para_end(l):
        return (not l.strip() or l.startswith(("#", ">", "|", "```", "![")) or re.match(r"^\s*([-*]|\d+\.)\s", l) or l.strip() == "---")

    while i < len(lines):
        line = lines[i]
        s = line.strip()
        if not s or s == "---":
            i += 1
            continue
        if s.startswith("```"):
            lang = s[3:]
            buf = []
            i += 1
            while i < len(lines) and not lines[i].strip().startswith("```"):
                buf.append(lines[i])
                i += 1
            i += 1
            out.append('<pre><code class="lang-%s">%s</code></pre>' % (html.escape(lang), html.escape("\n".join(buf))))
            continue
        m = re.match(r"^(#{1,3})\s+(.*)$", s)
        if m:
            level, text = len(m.group(1)), m.group(2).strip()
            hid = slugify(text, seen)
            heads.append((level, hid, re.sub(r"<[^>]+>", "", inline(text))))
            cls = ' class="chapter"' if level == 1 and len(heads) > 1 else ""
            out.append('<h%d id="%s"%s>%s</h%d>' % (level, hid, cls, inline(text), level))
            i += 1
            continue
        m = re.match(r"^!\[([^\]]*)\]\(([^)]+)\)$", s)
        if m:
            out.append("<p>%s</p>" % picture(m.group(1), m.group(2), image_map))
            i += 1
            continue
        if s.startswith(">"):
            buf = []
            while i < len(lines) and lines[i].strip().startswith(">"):
                buf.append(lines[i].strip()[1:].strip())
                i += 1
            out.append("<blockquote><p>%s</p></blockquote>" % inline(" ".join(buf)))
            continue
        if s.startswith("|"):
            rows = []
            while i < len(lines) and lines[i].strip().startswith("|"):
                rows.append([cell.strip() for cell in lines[i].strip().strip("|").split("|")])
                i += 1
            head, body = rows[0], [r for r in rows[1:] if not all(re.match(r"^:?-+:?$", x) for x in r)]
            t = "<table><thead><tr>%s</tr></thead><tbody>%s</tbody></table>" % (
                "".join("<th>%s</th>" % inline(x) for x in head),
                "".join("<tr>%s</tr>" % "".join("<td>%s</td>" % inline(x) for x in r) for r in body),
            )
            out.append(t)
            continue
        if re.match(r"^\s*([-*]|\d+\.)\s", line):
            items = []  # (indent, ordered, text)
            while i < len(lines):
                l = lines[i]
                mm = re.match(r"^(\s*)([-*]|\d+\.)\s+(.*)$", l)
                if mm:
                    items.append([len(mm.group(1)), mm.group(2)[-1] == ".", mm.group(3)])
                    i += 1
                elif l.strip() and l.startswith("  ") and items:
                    items[-1][2] += " " + l.strip()  # continuation line
                    i += 1
                else:
                    break
            out.append(render_list(items, image_map))
            continue
        buf = [s]
        i += 1
        while i < len(lines) and not para_end(lines[i]):
            buf.append(lines[i].strip())
            i += 1
        out.append("<p>%s</p>" % inline(" ".join(buf)))
    return "\n".join(out), heads


def render_list(items, image_map):
    html_parts, stack = [], []
    for indent, ordered, text in items:
        tag = "ol" if ordered else "ul"
        if not stack or indent > stack[-1][0]:
            html_parts.append("<%s>" % tag)
            stack.append((indent, tag))
        else:
            while stack and indent < stack[-1][0]:
                html_parts.append("</li></%s>" % stack.pop()[1])
            html_parts.append("</li>")
        html_parts.append("<li>%s" % inline(text, image_map))
    while stack:
        html_parts.append("</li></%s>" % stack.pop()[1])
    return "".join(html_parts)


# ---------------------------------------------------------------- assets
def build_assets():
    out = os.path.join(DIST, "assets")
    os.makedirs(os.path.join(out, "shots"), exist_ok=True)
    os.makedirs(os.path.join(out, "manual"), exist_ok=True)
    shutil.copytree(os.path.join(SRC, "fonts"), os.path.join(DIST, "fonts"))
    image_map = {}
    try:
        from PIL import Image
    except ImportError:
        Image = None

    def stamp(path):
        # Pictures are kept by browsers for a year (htaccess), so their address carries a
        # short hash of the file: a remade picture gets a new address and is fetched again.
        import hashlib
        with open(path, "rb") as f:
            return "?v=" + hashlib.sha1(f.read()).hexdigest()[:8]

    def convert(src, dst_dir, width, quality):
        name = os.path.splitext(os.path.basename(src))[0]
        if Image is None:
            shutil.copy(src, os.path.join(dst_dir, name + ".png"))
            return name + ".png" + stamp(src), 1400, 875
        im = Image.open(src).convert("RGB")
        if im.width > width:
            im = im.resize((width, round(im.height * width / im.width)), Image.LANCZOS)
        im.save(os.path.join(dst_dir, name + ".webp"), "WEBP", quality=quality, method=6)
        return name + ".webp" + stamp(os.path.join(dst_dir, name + ".webp")), im.width, im.height

    # The README's screenshots (docs/*.png) and the manual's pictures, both made by docs/make-pictures.sh.
    for f in sorted(f for f in os.listdir(DOCS) if f.endswith(".png")):
        fn, w, h = convert(os.path.join(DOCS, f), os.path.join(out, "shots"), 1600, 82)
        image_map["shot:" + f] = (w, h, "/assets/shots/" + fn)
    manual_images = os.path.join(DOCS, "manual", "images")
    for f in sorted(f for f in os.listdir(manual_images) if f.endswith(".png")):
        fn, w, h = convert(os.path.join(manual_images, f), os.path.join(out, "manual"), 1400, 80)
        image_map[f] = (w, h, "/assets/manual/" + fn)
    # The German pages show the program in German: docs/de/ holds those pictures, under the
    # same names as the English ones they stand in for.
    german = os.path.join(DOCS, "de")
    os.makedirs(os.path.join(out, "shots", "de"), exist_ok=True)
    for f in sorted(f for f in os.listdir(german) if f.endswith(".png")):
        fn, w, h = convert(os.path.join(german, f), os.path.join(out, "shots", "de"), 1600, 82)
        image_map["de:" + f] = (w, h, "/assets/shots/de/" + fn)

    icon_src = os.path.join(ROOT, "assets", "icon-256.png")
    if Image is not None:
        big = Image.open(icon_src).convert("RGBA")
        for size in (32, 64, 180, 192):
            big.resize((size, size), Image.LANCZOS).save(os.path.join(out, "icon-%d.png" % size))
        # A share picture: the app's dark background with the icon and a screenshot.
        og = Image.new("RGB", (1200, 630), (17, 19, 24))
        shot = Image.open(os.path.join(DOCS, "fdm-preview.png")).convert("RGB")
        shot = shot.resize((760, round(shot.height * 760 / shot.width)), Image.LANCZOS)
        og.paste(shot, (400, 120))
        og.paste(big.resize((220, 220), Image.LANCZOS), (110, 205), big.resize((220, 220), Image.LANCZOS))
        og.save(os.path.join(out, "og.png"), optimize=True)
    else:
        for size in (32, 64, 180, 192):
            shutil.copy(icon_src, os.path.join(out, "icon-%d.png" % size))
        shutil.copy(icon_src, os.path.join(out, "og.png"))
    shutil.copy(os.path.join(ROOT, "assets", "icon-512.png"), os.path.join(out, "icon-512.png"))
    # The starter bear for the plate on the start page (written by `cargo test website_bear -- --ignored`).
    shutil.copy(os.path.join(SRC, "bear.bin"), os.path.join(out, "bear.bin"))
    return image_map


def write(path, text):
    full = os.path.join(DIST, path.lstrip("/"))
    if full.endswith("/"):
        full += "index.html"
    os.makedirs(os.path.dirname(full), exist_ok=True)
    with open(full, "w", encoding="utf-8") as f:
        f.write(text)


VERSION = "1"


def main():
    global VERSION
    import hashlib
    import pages

    args = argparse.ArgumentParser(description="Builds the HybridSlicer website into website/dist/.")
    args.add_argument("--version", default=os.environ.get("SITE_VERSION") or None,
                      help="the newest published release (default: Cargo.toml's version)")
    version = (args.parse_args().version or cargo_version()).lstrip("v")

    css = open(os.path.join(SRC, "site.css"), encoding="utf-8").read()
    js = open(os.path.join(SRC, "site.js"), encoding="utf-8").read()
    VERSION = hashlib.sha1((css + js).encode()).hexdigest()[:8]

    if os.path.isdir(DIST):
        shutil.rmtree(DIST)
    os.makedirs(DIST)
    image_map = build_assets()
    with open(os.path.join(DIST, "site.css"), "w", encoding="utf-8") as f:
        f.write(css)
    with open(os.path.join(DIST, "site.js"), "w", encoding="utf-8") as f:
        f.write(js)

    manual_md = read("docs", "manual.md")
    # The wiki has its own navigation, so the manual's own contents list goes.
    manual_md = re.sub(r"\*\*Contents\*\*\n\n(?:\s*- .*\n)+", "", manual_md)
    manual_html, manual_heads = markdown(manual_md, image_map)

    newest = tuple(int(x) for x in version.split("."))
    # Notes for a release that isn't out yet stay off the site until it is.
    notes = [n for n in release_notes() if tuple(int(x) for x in n[0].split(".")) <= newest]
    if not notes or notes[0][0] != version:
        print("note: links go to %s, the newest release notes are for %s" % (version, notes[0][0] if notes else "none"))
    seen = set()
    releases = []
    for v, date, md in notes:
        seen.add("v" + v.replace(".", "-"))
        body, _ = markdown(md, image_map, seen)
        releases.append((v, date, body))
    readme_parts = readme()
    readme_parts["features"] = [(title, markdown(md, image_map)[0]) for title, md in readme_parts["features"]]
    data = {"image_map": image_map, "manual": (manual_html, manual_heads), "version": version,
            "downloads": downloads(version), "readme": readme_parts, "releases": releases}

    def images_for(lang):
        """The pictures for pages in this language: German ones where there are any."""
        if lang == "en":
            return image_map
        own = {k[3:]: v for k, v in image_map.items() if k.startswith("de:")}
        return dict(image_map, **own, **{"shot:" + f: v for f, v in own.items()})

    routes = []
    for lang in LANGS:
        for path, builder in pages.ROUTES:
            c = Ctx(lang, path)
            title, desc, body, opts = builder(c, **dict(data, image_map=images_for(lang)))
            text = page(c, title, desc, body, **opts)
            out_path = path if lang == "en" else "/de" + path
            write(out_path, text)
            routes.append(out_path)

    # 404 page (Hostinger serves it through .htaccess)
    c = Ctx("en", "/404/")
    t, d, b, o = pages.not_found(c)
    write("/404.html", page(c, t, d, b, **o))

    shutil.copy(os.path.join(SRC, "htaccess"), os.path.join(DIST, ".htaccess"))
    with open(os.path.join(DIST, "robots.txt"), "w") as f:
        f.write("User-agent: *\nAllow: /\nSitemap: %s/sitemap.xml\n" % SITE_URL)
    with open(os.path.join(DIST, "sitemap.xml"), "w") as f:
        f.write('<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n')
        for r in routes:
            f.write("  <url><loc>%s%s</loc></url>\n" % (SITE_URL, r))
        f.write("</urlset>\n")
    with open(os.path.join(DIST, "site.webmanifest"), "w") as f:
        json.dump({"name": "HybridSlicer", "short_name": "HybridSlicer", "icons": [{"src": "/assets/icon-192.png", "sizes": "192x192", "type": "image/png"}, {"src": "/assets/icon-512.png", "sizes": "512x512", "type": "image/png"}], "theme_color": "#111318", "background_color": "#111318", "display": "standalone"}, f)
    print("Built %d pages into %s" % (len(routes) + 1, DIST))


if __name__ == "__main__":
    main()
