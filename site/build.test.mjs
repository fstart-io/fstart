import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { buildSite } from "./build.mjs";

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

function walkHtml(dir, out = []) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) walkHtml(full, out);
    else if (entry.name.endsWith(".html")) out.push(full);
  }
  return out;
}

function resolveTarget(siteRoot, fromFile, href) {
  const clean = href.split("#")[0].split("?")[0];
  if (!clean) return fromFile;
  const base = path.resolve(path.dirname(fromFile), clean);
  if (fs.existsSync(base) && fs.statSync(base).isDirectory()) {
    return path.join(base, "index.html");
  }
  return base;
}

test("buildSite emits relative links that resolve across real book and assembler", () => {
  const realBook = path.join(REPO_ROOT, "target/book");
  assert.ok(
    fs.existsSync(path.join(realBook, "index.html")),
    "run `mdbook build docs` before `node --test site/build.test.mjs`",
  );
  const realAssembler = path.join(REPO_ROOT, "tools/image-web/www");

  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "fstart-site-test-"));
  try {
    const outDir = path.join(tmp, "out");
    buildSite({ outDir, bookDir: realBook, assemblerDir: realAssembler });

    for (const req of [".nojekyll", "crab.svg", "base.css", "theme.js", "docs/docs.css", "build/index.html"]) {
      assert.ok(fs.existsSync(path.join(outDir, req)), `missing ${req}`);
    }

    const htmlFiles = walkHtml(outDir);
    assert.ok(htmlFiles.length >= 28, `expected >=28 html files, got ${htmlFiles.length}`);

    const flashHtml = fs.readFileSync(path.join(outDir, "docs/architecture/flash.html"), "utf8");
    assert.ok(flashHtml.includes('<body class="docs">'), "book chapters must use the unified docs shell");
    assert.ok(flashHtml.includes('<nav class="side"'), "book chapters must include the unified sidebar");
    assert.ok(flashHtml.includes('href="../architecture/flash.html" aria-current="page"'), "current book chapter must be highlighted in sidebar");
    assert.ok(flashHtml.includes("<h3>On this page</h3>"), "book chapters must render the right-hand TOC");

    for (const file of htmlFiles) {
      const relFile = path.relative(outDir, file);
      const text = fs.readFileSync(file, "utf8");
      assert.ok(!text.includes("noindex"), `${relFile} must not contain noindex`);
      assert.ok(!text.includes("here.now"), `${relFile} must not reference here.now`);

      for (const match of text.matchAll(/\b(?:href|src)="([^"]+)"/g)) {
        const href = match[1];
        if (/^(?:https?:|mailto:|data:|#|javascript:)/.test(href)) continue;
        assert.ok(
          !href.startsWith("/"),
          `${relFile}: root-absolute link ${href} breaks subpath hosting (fstart-io.github.io/fstart/)`,
        );
        const target = resolveTarget(outDir, file, href);
        assert.ok(
          target.startsWith(outDir),
          `${relFile}: relative link ${href} escapes site root`,
        );
        assert.ok(fs.existsSync(target), `${relFile}: broken link ${href}`);
      }
    }
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test("buildSite preserves existing output directory on invalid input", () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "fstart-site-preserve-"));
  try {
    const outDir = path.join(tmp, "out");
    fs.mkdirSync(outDir);
    const sentinel = path.join(outDir, "keep.txt");
    fs.writeFileSync(sentinel, "intact");

    assert.throws(() => buildSite({ outDir, bookDir: path.join(tmp, "missing-book") }));
    assert.equal(fs.readFileSync(sentinel, "utf8"), "intact");
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test("standalone assembler index.html has no site-only root links", () => {
  const html = fs.readFileSync(path.join(REPO_ROOT, "tools/image-web/www/index.html"), "utf8");
  assert.ok(!html.includes('href="/crab.svg"'));
  assert.ok(!html.includes('href="/docs/"'));
  assert.ok(html.includes('href="#/"'));
});
