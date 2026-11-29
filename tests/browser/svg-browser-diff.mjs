import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createServer } from "node:http";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, extname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { chromium, firefox, webkit } from "playwright";

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const cliPath = join(repoRoot, "tools/seecode/scripts/seecode.mjs");
const checkerPath =
  process.env.SVG_SAFETY_CHECK ?? join(repoRoot, "target/debug/svg-safety-check");

const cleanSvg = `<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24">
  <defs><linearGradient id="paint"><stop offset="0" stop-color="#123456"/><stop offset="1" stop-color="#abcdef"/></linearGradient></defs>
  <rect width="24" height="24" fill="url(#paint)"/>
  <image x="0" y="0" width="1" height="1" href="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+j9x8AAAAASUVORK5CYII="/>
</svg>`;

const unsafeSvg = `<svg xmlns="http://www.w3.org/2000/svg" onload="document.documentElement.setAttribute('data-svg-script-ran','yes');fetch('/exfil?from=onload').catch(()=>{})">
  <script>document.documentElement.setAttribute('data-svg-script-ran','yes');fetch('/exfil?from=script').catch(()=>{})</script>
  <image href="/pixel.png" width="1" height="1"/>
</svg>`;

function checkSvg(svg, shouldBeClean, label) {
  const result = spawnSync(checkerPath, [], {
    input: svg,
    encoding: "utf8",
    timeout: 15_000,
    maxBuffer: 4 * 1024 * 1024,
  });
  assert.ifError(result.error);
  let report;
  try {
    report = JSON.parse(result.stdout);
  } catch (error) {
    throw new Error(`${label}: checker did not return JSON; stdout=${result.stdout}; stderr=${result.stderr}; cause=${error}`);
  }
  if (shouldBeClean) {
    assert.equal(result.status, 0, `${label} should be accepted: ${JSON.stringify(report)}`);
    assert.deepEqual(report.violations, [], `${label} should have no violations`);
  } else {
    assert.equal(result.status, 1, `${label} should be rejected: ${JSON.stringify(report)}`);
    assert.ok(report.violations.length > 0, `${label} should return violation details`);
  }
  return report;
}

function runSeeCodeCli(workdir, args) {
  const env = {
    ...process.env,
    SEECODE_FONT_CACHE: join(workdir, "font-cache"),
  };
  const result = spawnSync(process.execPath, [cliPath, ...args], {
    cwd: workdir,
    env,
    encoding: "utf8",
    timeout: 60_000,
    maxBuffer: 16 * 1024 * 1024,
  });
  assert.equal(
    result.status,
    0,
    `SeeCode CLI ${args.join(" ")} failed: stdout=${result.stdout}; stderr=${result.stderr}`,
  );
  return result.stdout;
}

function generateRealSeeCodeSvg(workdir) {
  const spec = {
    type: "architecture",
    title: "WP-AS-13B real SeeCode browser fixture",
    nodes: [
      { id: "api", label: "API" },
      { id: "db", label: "Database" },
    ],
    edges: [["api", "db", "writes"]],
    fonts: "system",
    skin: "light",
  };
  writeFileSync(join(workdir, "spec.json"), JSON.stringify(spec));

  const renderOutput = runSeeCodeCli(workdir, ["render", "spec.json"]);
  const renderLine = renderOutput
    .split(/\r?\n/)
    .find((line) => line.trimStart().startsWith("{"));
  assert.ok(renderLine, `SeeCode render returned no JSON line: ${renderOutput}`);
  const renderResult = JSON.parse(renderLine);
  assert.equal(renderResult.ok, true, `SeeCode render failed: ${renderOutput}`);
  assert.equal(typeof renderResult.out, "string", "SeeCode render must return an output path");

  const htmlName = basename(renderResult.out);
  runSeeCodeCli(workdir, ["export", htmlName, "--formats", "svg"]);
  const svgName = `${basename(htmlName, extname(htmlName))}.svg`;
  return readFileSync(join(workdir, svgName), "utf8");
}

const requestLog = [];
const png = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+j9x8AAAAASUVORK5CYII=",
  "base64",
);

let e7Svg = "";
const embedHtml = `<!doctype html>
<html><head><meta charset="utf-8"><title>SVG embed contexts</title></head>
<body>
  <img id="img" width="100" height="100" src="/e7.svg?ctx=img">
  <object id="obj" width="100" height="100" type="image/svg+xml" data="/e7.svg?ctx=object"></object>
  <embed id="emb" width="100" height="100" type="image/svg+xml" src="/e7.svg?ctx=embed">
  <iframe id="frame" width="100" height="100" src="/e7.svg?ctx=iframe"></iframe>
</body></html>`;

const server = createServer((request, response) => {
  const url = new URL(request.url ?? "/", `http://${request.headers.host}`);
  requestLog.push(`${url.pathname}${url.search}`);

  if (url.pathname === "/e7.svg") {
    response.writeHead(200, { "content-type": "image/svg+xml; charset=utf-8" });
    response.end(e7Svg);
    return;
  }
  if (url.pathname === "/clean.svg") {
    response.writeHead(200, { "content-type": "image/svg+xml; charset=utf-8" });
    response.end(cleanSvg);
    return;
  }
  if (url.pathname === "/unsafe.svg") {
    response.writeHead(200, { "content-type": "image/svg+xml; charset=utf-8" });
    response.end(unsafeSvg);
    return;
  }
  if (url.pathname === "/embed.html") {
    response.writeHead(200, { "content-type": "text/html; charset=utf-8" });
    response.end(embedHtml);
    return;
  }
  if (url.pathname === "/pixel.png") {
    response.writeHead(200, { "content-type": "image/png", "content-length": png.length });
    response.end(png);
    return;
  }
  if (url.pathname === "/exfil") {
    response.writeHead(204);
    response.end();
    return;
  }
  if (url.pathname === "/favicon.ico") {
    response.writeHead(204);
    response.end();
    return;
  }
  response.writeHead(404);
  response.end("not found");
});

async function listen(server) {
  await new Promise((resolveListen, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", resolveListen);
  });
  const address = server.address();
  assert.ok(address && typeof address === "object");
  return `http://127.0.0.1:${address.port}`;
}

function installExternalRequestGuard(context, origin) {
  const externalRequests = [];
  context.route("**/*", async (route) => {
    const url = new URL(route.request().url());
    if (url.origin !== origin) {
      externalRequests.push(url.href);
      await route.abort();
      return;
    }
    await route.continue();
  });
  return externalRequests;
}

async function trackedPage(context, origin, allowedPaths, externalRequests) {
  const unexpectedLocalRequests = [];
  const page = await context.newPage();
  page.on("request", (request) => {
    const url = new URL(request.url());
    if (url.origin === origin && !allowedPaths.has(url.pathname) && url.pathname !== "/favicon.ico") {
      unexpectedLocalRequests.push(`${url.pathname}${url.search}`);
    }
  });
  return { page, externalRequests, unexpectedLocalRequests };
}

function assertNoUnexpectedRequests(label, externalRequests, unexpectedLocalRequests) {
  assert.deepEqual(externalRequests, [], `${label}: external requests were attempted`);
  assert.deepEqual(unexpectedLocalRequests, [], `${label}: unexpected local resource requests were attempted`);
}

async function testBrowser(engineName, engine, origin) {
  const browser = await engine.launch({ headless: true });
  try {
    console.log(`[${engineName}] browser version: ${browser.version()}`);
    const context = await browser.newContext();
    const externalRequests = installExternalRequestGuard(context, origin);

    // Standalone SVG document.
    externalRequests.length = 0;
    const standalone = await trackedPage(context, origin, new Set(["/e7.svg"]), externalRequests);
    const standaloneStart = requestLog.length;
    await standalone.page.goto(`${origin}/e7.svg`, { waitUntil: "load" });
    await standalone.page.waitForTimeout(200);
    const standaloneState = await standalone.page.evaluate(() => ({
      contentType: document.contentType,
      rootName: document.documentElement.localName,
      rootNamespace: document.documentElement.namespaceURI,
      scriptCount: document.querySelectorAll("script").length,
      scriptMarker: document.documentElement.getAttribute("data-svg-script-ran"),
      foreignObjectCount: document.getElementsByTagNameNS(
        "http://www.w3.org/2000/svg",
        "foreignObject",
      ).length,
    }));
    assert.equal(standaloneState.contentType, "image/svg+xml");
    assert.equal(standaloneState.rootName, "svg");
    assert.equal(standaloneState.rootNamespace, "http://www.w3.org/2000/svg");
    assert.equal(standaloneState.scriptCount, 0);
    assert.equal(standaloneState.scriptMarker, null);
    assert.equal(standaloneState.foreignObjectCount, 0);
    assertNoUnexpectedRequests(
      `${engineName} standalone`,
      standalone.externalRequests,
      standalone.unexpectedLocalRequests,
    );
    assert.ok(
      requestLog.slice(standaloneStart).some((entry) => entry.startsWith("/e7.svg")),
      `${engineName}: standalone SVG was not requested`,
    );
    await standalone.page.close();

    // The same accepted bytes in img, object, embed and iframe contexts.
    externalRequests.length = 0;
    const embedded = await trackedPage(
      context,
      origin,
      new Set(["/embed.html", "/e7.svg"]),
      externalRequests,
    );
    const embedStart = requestLog.length;
    await embedded.page.goto(`${origin}/embed.html`, { waitUntil: "load" });
    await embedded.page.waitForFunction(() => {
      const image = document.querySelector("#img");
      return image instanceof HTMLImageElement && image.complete && image.naturalWidth > 0;
    });
    await embedded.page.waitForTimeout(400);
    assertNoUnexpectedRequests(
      `${engineName} embedded contexts`,
      embedded.externalRequests,
      embedded.unexpectedLocalRequests,
    );
    const embeddedRequests = requestLog.slice(embedStart).filter((entry) => entry.startsWith("/e7.svg"));
    for (const contextName of ["img", "object", "embed", "iframe"]) {
      assert.ok(
        embeddedRequests.some((entry) => entry.includes(`ctx=${contextName}`)),
        `${engineName}: ${contextName} context did not request the accepted SVG`,
      );
    }
    await embedded.page.close();

    // A clean data-URI + fragment fixture must also stay local in each engine.
    externalRequests.length = 0;
    const clean = await trackedPage(context, origin, new Set(["/clean.svg"]), externalRequests);
    await clean.page.goto(`${origin}/clean.svg`, { waitUntil: "load" });
    await clean.page.waitForTimeout(150);
    assertNoUnexpectedRequests(
      `${engineName} clean data/fragment fixture`,
      clean.externalRequests,
      clean.unexpectedLocalRequests,
    );
    await clean.page.close();

    // Negative control: the sanitizer rejects this input, and the local-only
    // browser harness confirms that a raw standalone SVG can run script/load resources.
    externalRequests.length = 0;
    const unsafe = await trackedPage(
      context,
      origin,
      new Set(["/unsafe.svg", "/exfil", "/pixel.png"]),
      externalRequests,
    );
    const unsafeStart = requestLog.length;
    await unsafe.page.goto(`${origin}/unsafe.svg`, { waitUntil: "load" });
    await unsafe.page.waitForTimeout(300);
    const scriptMarker = await unsafe.page.evaluate(() =>
      document.documentElement.getAttribute("data-svg-script-ran"),
    );
    const unsafeRequests = requestLog.slice(unsafeStart);
    const negativeControlObserved =
      scriptMarker === "yes" &&
      unsafeRequests.some((entry) => entry.startsWith("/exfil")) &&
      unsafeRequests.some((entry) => entry.startsWith("/pixel.png"));
    await unsafe.page.close();
    await context.close();

    console.log(
      `[${engineName}] accepted SVG inert in standalone/img/object/embed/iframe; negative control: ${JSON.stringify({
        scriptMarker,
        requests: unsafeRequests,
        observed: negativeControlObserved,
      })}`,
    );
    return negativeControlObserved;
  } finally {
    await browser.close();
  }
}

async function main() {
  const tempRoot = mkdtempSync(join(tmpdir(), "wp-as-13b-browser-diff-"));
  try {
    e7Svg = generateRealSeeCodeSvg(tempRoot);
    assert.ok(e7Svg.includes("<svg"), "real SeeCode output must be SVG");
    checkSvg(e7Svg, true, "real SeeCode e7 SVG");
    checkSvg(cleanSvg, true, "clean data URI / fragment fixture");
    const unsafeReport = checkSvg(unsafeSvg, false, "unsafe standalone SVG control");
    assert.ok(
      unsafeReport.violations.some((violation) => violation.code === "S_SVG_SCRIPT"),
      "unsafe control must be rejected for its script element",
    );

    const origin = await listen(server);
    try {
      const negativeControls = [];
      negativeControls.push(await testBrowser("Chromium", chromium, origin));
      negativeControls.push(await testBrowser("Firefox", firefox, origin));
      negativeControls.push(await testBrowser("WebKit", webkit, origin));
      assert.ok(
        negativeControls.some(Boolean),
        "browser harness did not observe script + local network behavior in any engine",
      );
    } finally {
      await new Promise((resolveClose, reject) =>
        server.close((error) => (error ? reject(error) : resolveClose())),
      );
    }
  } finally {
    rmSync(tempRoot, { recursive: true, force: true });
  }
}

main().catch((error) => {
  console.error(error);
  process.exitCode = 1;
});
