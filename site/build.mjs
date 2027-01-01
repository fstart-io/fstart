#!/usr/bin/env node
// Assemble the static fstart.io site using relative URLs so the same artifact
// works at both https://fstart.io/ and https://fstart-io.github.io/fstart/:
//   /                     landing page
//   /docs/                unified docs shell (Quick start + todo!() placeholders)
//   /docs/architecture/   The fstart Book chapters rendered inside the docs shell (--book)
//   /build/               web firmware assembler (--assembler, optional)

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const REPO_URL = "https://github.com/fstart-io/fstart";
const CRABEFI_URL = "https://github.com/ArthurHeymans/CrabEFI";
const SITE_DIR = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(SITE_DIR, "..");

const THEME_BUTTON =
  '<button type="button" class="theme" aria-label="Switch between light and dark">' +
  '<svg viewBox="0 0 16 16" width="17" height="17" aria-hidden="true">' +
  '<circle cx="8" cy="8" r="6.2" fill="none" stroke="currentColor" stroke-width="1.5"/>' +
  '<path d="M8 1.8a6.2 6.2 0 0 1 0 12.4z" fill="currentColor"/></svg></button>';

const TABS_SCRIPT =
  '<script>document.querySelectorAll(".tabs").forEach(t=>{' +
  'const b=[...t.querySelectorAll("[role=tab]")],p=[...t.querySelectorAll("[role=tabpanel]")];' +
  'b.forEach((x,i)=>x.onclick=()=>{b.forEach((y,k)=>y.setAttribute("aria-selected",k===i));' +
  'p.forEach((y,k)=>y.hidden=k!==i)})})</script>';

const EXAMPLES = [
  ["Servers", [["msi-s4056", "MSI S4056"], ["tyan-s8040", "Tyan S8040"]]],
  ["Laptops", [["lenovo-t480", "ThinkPad T480"], ["framework-lotus", "Framework 16 (AMD)"]]],
  ["Desktops", [["lenovo-m900-tiny", "ThinkCentre M900 Tiny"]]],
  ["Single-board computers", [["orangepi-pc2", "Orange Pi PC2"], ["sifive-unmatched", "HiFive Unmatched"]]],
];

const ASSET_EXT = /\.(?:svg|png|jpe?g|webp|gif)$/i;

function escapeHtml(text) {
  return text
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;");
}

function stripTags(html) {
  return html.replace(/<[^>]+>/g, "").trim();
}

function loadInlineCrab() {
  const raw = fs.readFileSync(path.join(REPO_ROOT, "docs/assets/logos/pcb-crab.svg"), "utf8");
  const inner = raw
    .replace(/^<svg[^>]*>/, "")
    .replace(/<\/svg>\s*$/, "")
    .replace(/<title[^>]*>.*?<\/title>\s*/s, "")
    .replace(/<desc[^>]*>.*?<\/desc>\s*/s, "")
    .trim();
  return `<svg class="crab" viewBox="0 0 136 128" fill="none" aria-hidden="true">${inner}</svg>`;
}

function loadBookChapters() {
  const summary = fs.readFileSync(path.join(REPO_ROOT, "docs/book/SUMMARY.md"), "utf8");
  const chapters = [];
  for (const match of summary.matchAll(/^\s*-\s+\[([^\]]+)\]\(([^)]+\.md)\)/gm)) {
    const [, title, mdFile] = match;
    if (mdFile === "introduction.md") continue;
    const htmlFile = mdFile.replace(/\.md$/, ".html");
    chapters.push({ title, file: htmlFile, href: `architecture/${htmlFile}` });
  }
  if (chapters.length === 0) {
    throw new Error("docs/book/SUMMARY.md contains no chapter links");
  }
  return chapters;
}

function extractMainHtml(bookHtml, label) {
  const match = bookHtml.match(/<main>([\s\S]*?)<\/main>/);
  if (!match) {
    throw new Error(`book page ${label} does not contain <main>...</main>`);
  }
  return match[1].trim();
}

function extractTocHtml(articleHtml) {
  const entries = [];
  for (const match of articleHtml.matchAll(
    /<li id="([^"]+)">\s*<h2>([\s\S]*?)<\/h2>|<h2 id="([^"]+)">([\s\S]*?)<\/h2>/g,
  )) {
    const id = match[1] ?? match[3];
    const title = stripTags(match[2] ?? match[4]);
    if (title) {
      entries.push(`<li><a href="#${escapeHtml(id)}">${title}</a></li>`);
    }
  }
  return entries.length > 0 ? `<h3>On this page</h3><ul class="plain">${entries.join("")}</ul>` : "";
}

function headerHtml(crab, rootPrefix, activeNav = null) {
  const home = rootPrefix || "./";
  const cur = (name) => (activeNav === name ? ' aria-current="page"' : "");
  return (
    `<header class="nav"><div class="wrap">` +
    `<a class="brand" href="${home}">${crab}<b>fstart</b></a>` +
    `<nav aria-label="Site">` +
    `<a href="${rootPrefix}build/"${cur("build")}>Assembler</a>` +
    `<a href="${rootPrefix}docs/"${cur("docs")}>Docs</a>` +
    `<a href="${rootPrefix}docs/architecture/"${cur("architecture")}>Architecture</a>` +
    `<a href="${REPO_URL}">GitHub</a>` +
    `${THEME_BUTTON}</nav></div></header>`
  );
}

function footerHtml() {
  return (
    `<footer class="foot"><div class="wrap">` +
    `<span><b>Experimental.</b> Internals, APIs and the board format may change without notice.</span>` +
    `<span>MIT or Apache-2.0</span>` +
    `<a href="${REPO_URL}">Source</a>` +
    `<a href="${REPO_URL}/releases">Nightly releases</a>` +
    `</div></footer>`
  );
}

function documentHtml({ title, description, rootPrefix, extraCss = "", bodyClass = "", body }) {
  const cls = bodyClass ? ` class="${bodyClass}"` : "";
  return (
    `<!doctype html><html lang="en"><head>` +
    `<meta charset="utf-8">` +
    `<meta name="viewport" content="width=device-width,initial-scale=1">` +
    `<title>${escapeHtml(title)}</title>` +
    `<meta name="description" content="${escapeHtml(description)}">` +
    `<link rel="icon" href="${rootPrefix}crab.svg">` +
    `<link rel="stylesheet" href="${rootPrefix}base.css">` +
    `${extraCss}` +
    `<script src="${rootPrefix}theme.js"></script>` +
    `</head><body${cls}>${body}</body></html>\n`
  );
}

function landingHtml(crab) {
  const examples = EXAMPLES.map(
    ([kind, boards]) =>
      `<dt>${escapeHtml(kind)}</dt><dd>` +
      boards.map(([id, name]) => `<a href="build/#/board/${id}">${escapeHtml(name)}</a>`).join(", ") +
      `</dd>`,
  ).join("");

  const doors =
    `<div class="doors">` +
    `<div class="door"><h2>I have a board</h2>` +
    `<p class="muted">Choose your board from the ones fstart supports, add your settings and files, and download an image. It all happens in your browser.</p>` +
    `<p class="eg">A few examples</p><dl class="kinds">${examples}</dl>` +
    `<a class="btn" href="build/">See all supported boards</a></div>` +
    `<div class="door"><h2>I want to learn</h2>` +
    `<p class="muted">Run fstart on your own computer in three steps, then read how it works.</p>` +
    `<ul class="plain">` +
    `<li><a href="docs/">Quick start</a></li>` +
    `<li><a href="docs/architecture/">The architecture book</a></li>` +
    `<li><a class="todo" href="docs/beginner-guide.html">Beginner guide <code>todo!()</code></a></li>` +
    `<li><a class="todo" href="docs/flash-a-board.html">Flash your first board <code>todo!()</code></a></li>` +
    `<li><a class="todo" href="docs/recover.html">Recover from a bad flash <code>todo!()</code></a></li>` +
    `</ul><a class="btn alt" href="docs/">Read the docs</a></div>` +
    `<div class="door"><h2>I want to contribute</h2>` +
    `<p class="muted">Port a board, write a driver, or write one of the pages that still say <code>todo!()</code>.</p>` +
    `<ul class="plain">` +
    `<li><a href="${REPO_URL}">Source on GitHub</a></li>` +
    `<li><a href="${REPO_URL}/issues">Open issues</a></li>` +
    `<li><a class="todo" href="docs/add-a-mainboard.html">Add a mainboard <code>todo!()</code></a></li>` +
    `<li><a class="todo" href="docs/write-a-driver.html">Write a driver <code>todo!()</code></a></li>` +
    `<li><a class="todo" href="docs/fbuild.html">fbuild commands <code>todo!()</code></a></li>` +
    `</ul><a class="btn alt" href="${REPO_URL}">Get the source</a></div>` +
    `</div>`;

  const main =
    `<main class="wrap"><div class="hero">${crab}` +
    `<h1>Write firmware in Rust.<br>Boot it on real boards.</h1>` +
    `<p class="lede">fstart boots x86, Arm and RISC&#8209;V boards into ` +
    `<a href="https://www.linuxboot.org/">LinuxBoot</a>, or into UEFI with ` +
    `<a href="${CRABEFI_URL}">CrabEFI</a>.</p>` +
    `<div class="btns">` +
    `<a class="btn" href="build/">Build an image</a>` +
    `<a class="btn alt" href="docs/">Get started</a>` +
    `<a class="btn alt" href="docs/architecture/">Architecture book</a>` +
    `</div></div>${doors}</main>`;

  return documentHtml({
    title: "fstart, firmware in Rust",
    description: "fstart is a firmware framework in Rust.",
    rootPrefix: "",
    body: headerHtml(crab, "") + main + footerHtml(),
  });
}

function sidebarHtml(sections, chapters, currentHref, docsPrefix) {
  const sectionHtml = sections
    .map((section) => {
      const items = section.items
        .map((item) => {
          const href = `${item.slug}.html`;
          const cur = href === currentHref ? ' aria-current="page"' : "";
          const cls = item.file ? "" : ' class="todo"';
          const badge = item.file ? "" : " <code>todo!()</code>";
          return `<li><a${cls} href="${docsPrefix}${href}"${cur}>${escapeHtml(item.title)}${badge}</a></li>`;
        })
        .join("");
      return `<h3>${escapeHtml(section.title)}</h3><ul class="plain">${items}</ul>`;
    })
    .join("");

  const introCur = currentHref === "architecture/index.html" ? ' aria-current="page"' : "";
  const chapterHtml = chapters
    .map((ch) => {
      const cur = ch.href === currentHref ? ' aria-current="page"' : "";
      return `<li><a href="${docsPrefix}${ch.href}"${cur}>${escapeHtml(ch.title)}</a></li>`;
    })
    .join("");

  return (
    `<nav class="side" aria-label="Documentation">${sectionHtml}` +
    `<h3>Architecture</h3>` +
    `<ul class="plain"><li><a href="${docsPrefix}architecture/"${introCur}>Introduction</a></li></ul>` +
    `<ol class="chapters" start="1">${chapterHtml}</ol></nav>`
  );
}

function docsPageHtml({
  crab,
  sections,
  chapters,
  title,
  currentHref,
  rootPrefix,
  docsPrefix,
  activeNav,
  articleHtml,
  tocHtml = "",
  includeTabs = false,
}) {
  const body =
    headerHtml(crab, rootPrefix, activeNav) +
    `<main class="sh">${sidebarHtml(sections, chapters, currentHref, docsPrefix)}` +
    `<article>${articleHtml}</article>` +
    `<aside class="toc">${tocHtml}</aside></main>` +
    (includeTabs ? TABS_SCRIPT : "");

  return documentHtml({
    title: `${title} | fstart docs`,
    description: "fstart documentation.",
    rootPrefix,
    extraCss: `<link rel="stylesheet" href="${docsPrefix}docs.css">`,
    bodyClass: "docs",
    body,
  });
}

function chapterPagerHtml(prev, next) {
  if (!prev && !next) return "";
  const prevHtml = prev
    ? `<a href="${prev.file}"><small>Previous</small><span>${escapeHtml(prev.title)}</span></a>`
    : "";
  const nextHtml = next
    ? `<a class="next-link" href="${next.file}"><small>Next</small><span>${escapeHtml(next.title)}</span></a>`
    : "";
  return `<nav class="pager" aria-label="Chapter navigation">${prevHtml}${nextHtml}</nav>`;
}

function todoArticleHtml(item) {
  return (
    `<h1>${escapeHtml(item.title)}</h1>` +
    `<pre class="term" style="margin:20px 0 26px"><span class="hi">thread 'reader' panicked at ${escapeHtml(item.source)}:1:1:</span>\n` +
    `not yet implemented: ${escapeHtml(item.title)}</pre>` +
    `<h2>What this page will cover</h2><p>${escapeHtml(item.covers)}</p>` +
    `<h2>Until then</h2><p>Read <a href="${item.untilHref}">${escapeHtml(item.untilLabel)}</a>.</p>` +
    `<div class="btns" style="margin-top:24px"><a class="btn alt" href="${REPO_URL}">Help write it</a></div>`
  );
}

function validateArtifact(dir, label) {
  const resolved = path.resolve(dir);
  if (!fs.existsSync(path.join(resolved, "index.html"))) {
    throw new Error(`${label} directory ${resolved} does not contain index.html`);
  }
  return resolved;
}

function mountBook(srcDir, dstDir, { crab, sections, chapters }) {
  fs.mkdirSync(dstDir, { recursive: true });
  for (const entry of fs.readdirSync(srcDir, { withFileTypes: true })) {
    if (entry.isFile() && ASSET_EXT.test(entry.name)) {
      fs.copyFileSync(path.join(srcDir, entry.name), path.join(dstDir, entry.name));
    }
  }

  const ordered = [
    { title: "The architecture of fstart", file: "index.html", href: "architecture/index.html" },
    ...chapters,
  ];

  for (let i = 0; i < ordered.length; i++) {
    const page = ordered[i];
    const raw = fs.readFileSync(path.join(srcDir, page.file), "utf8");
    const main = extractMainHtml(raw, page.file);
    const toc = extractTocHtml(main);
    const pager = chapterPagerHtml(ordered[i - 1] ?? null, ordered[i + 1] ?? null);
    const html = docsPageHtml({
      crab,
      sections,
      chapters,
      title: page.title,
      currentHref: page.href,
      rootPrefix: "../../",
      docsPrefix: "../",
      activeNav: "architecture",
      articleHtml: main + pager,
      tocHtml: toc,
    });
    fs.writeFileSync(path.join(dstDir, page.file), html);
    if (page.file === "index.html") {
      fs.writeFileSync(path.join(dstDir, "introduction.html"), html);
    }
  }
}

function mountAssembler(srcDir, dstDir) {
  fs.cpSync(srcDir, dstDir, { recursive: true });
  const indexPath = path.join(dstDir, "index.html");
  let html = fs.readFileSync(indexPath, "utf8");
  const navMarker = "<!-- SITE_NAV -->";
  const siteNav =
    `<nav class="site" aria-label="Site">` +
    `<a href="../docs/">Docs</a>` +
    `<a href="../docs/architecture/">Architecture</a>` +
    `<a href="${REPO_URL}">GitHub</a>` +
    `</nav>`;
  if (!html.includes(navMarker)) {
    throw new Error(`assembler ${indexPath} is missing ${navMarker} marker`);
  }
  html = html
    .replace('<a class="brand" href="#/">', '<a class="brand" href="../">')
    .replace(navMarker, siteNav);
  fs.writeFileSync(indexPath, html);
}

export function buildSite({ outDir, bookDir = null, assemblerDir = null }) {
  // Validate all inputs before touching outDir.
  const out = path.resolve(outDir);
  const resolvedBook = bookDir ? validateArtifact(bookDir, "book") : null;
  const resolvedAssembler = assemblerDir ? validateArtifact(assemblerDir, "assembler") : null;

  const crab = loadInlineCrab();
  const chapters = loadBookChapters();
  const { sections } = JSON.parse(fs.readFileSync(path.join(SITE_DIR, "docs/pages.json"), "utf8"));
  const renderedDocs = [];
  for (const section of sections) {
    for (const item of section.items) {
      const article = item.file
        ? fs.readFileSync(path.join(SITE_DIR, "docs", item.file), "utf8")
        : todoArticleHtml(item);
      const toc = item.file ? extractTocHtml(article) : "";
      renderedDocs.push([
        `${item.slug}.html`,
        docsPageHtml({
          crab,
          sections,
          chapters,
          title: item.title,
          currentHref: `${item.slug}.html`,
          rootPrefix: "../",
          docsPrefix: "",
          activeNav: "docs",
          articleHtml: article,
          tocHtml: toc,
          includeTabs: Boolean(item.file),
        }),
      ]);
    }
  }

  fs.mkdirSync(path.dirname(out), { recursive: true });
  const stage = fs.mkdtempSync(path.join(path.dirname(out), ".fstart-site-stage-"));
  try {
    fs.mkdirSync(path.join(stage, "docs"), { recursive: true });
    fs.copyFileSync(path.join(REPO_ROOT, "docs/assets/logos/pcb-crab.svg"), path.join(stage, "crab.svg"));
    fs.copyFileSync(path.join(SITE_DIR, "base.css"), path.join(stage, "base.css"));
    fs.copyFileSync(path.join(SITE_DIR, "theme.js"), path.join(stage, "theme.js"));
    fs.copyFileSync(path.join(SITE_DIR, "docs/docs.css"), path.join(stage, "docs/docs.css"));
    fs.writeFileSync(path.join(stage, ".nojekyll"), "");
    fs.writeFileSync(path.join(stage, "index.html"), landingHtml(crab));

    for (const [name, html] of renderedDocs) {
      fs.writeFileSync(path.join(stage, "docs", name), html);
    }

    if (resolvedBook) {
      mountBook(resolvedBook, path.join(stage, "docs/architecture"), { crab, sections, chapters });
    }
    if (resolvedAssembler) {
      mountAssembler(resolvedAssembler, path.join(stage, "build"));
    }

    fs.rmSync(out, { recursive: true, force: true });
    fs.renameSync(stage, out);
  } catch (err) {
    fs.rmSync(stage, { recursive: true, force: true });
    throw err;
  }
}

function parseArgs(argv) {
  const opts = { outDir: null, bookDir: null, assemblerDir: null };
  for (let i = 0; i < argv.length; i++) {
    const flag = argv[i];
    const value = argv[++i];
    if (!value) throw new Error(`missing value for ${flag}`);
    if (flag === "--out") opts.outDir = value;
    else if (flag === "--book") opts.bookDir = value;
    else if (flag === "--assembler") opts.assemblerDir = value;
    else throw new Error(`unknown option ${flag}`);
  }
  if (!opts.outDir) throw new Error("usage: node site/build.mjs --out DIR [--book DIR] [--assembler DIR]");
  return opts;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  buildSite(parseArgs(process.argv.slice(2)));
}
