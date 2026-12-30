import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { dirname, join } from "node:path";

// Run in the browser so that SVG namespaces, labels and CSS resolve as on the page.
function pictureViolations(doc) {
  const problems = [];
  for (const el of doc.querySelectorAll("img,svg,image,picture,video,canvas,object,embed,iframe")) {
    if (el.localName === "img" && el.closest(".top-logo,.footer-logo") &&
        ["/assets/svg/bird.svg", "/assets/favicon.svg"].includes(el.getAttribute("src"))) continue;
    // A maker's own official logo from the manifest (website/src/brand-assets.json), in the platform strip.
    if (el.localName === "img" && el.classList.contains("maker-logo") && el.closest("#hero-machines .maker") &&
        (el.getAttribute("src") || "").startsWith("/assets/brands/") && el.getAttribute("alt")) continue;
    // An integration's official logo (JetBrains), in the editor section: the colour file and the white one.
    if (el.localName === "img" && el.closest("#editor .integration-mark a") &&
        (el.getAttribute("src") || "").startsWith("/assets/brands/") && el.getAttribute("alt")) continue;
    // The one picture of the real desktop app, under the feature cards (tests/test_front_pages_show_the_app.py).
    if (el.localName === "img" && el.closest("section#desktop-app") &&
        el.getAttribute("src") === "/assets/desktop/review.webp" && el.getAttribute("alt")) continue;
    if (el.localName === "svg" && el.getAttribute("viewBox") === "0 0 24 24" &&
        ["width","height"].every(dim => {
          const value = Number(el.getAttribute(dim));
          return value >= 16 && value <= (el.closest(".feature-card h3") ? 28 : 24);
        }) && el.getAttribute("stroke") === "currentColor" && el.getAttribute("stroke-width") === "2" &&
        el.getAttribute("fill") === "none" && !el.querySelector("[fill],[stroke],[stroke-width],image,use,foreignObject")) continue;
    problems.push(el.outerHTML.slice(0, 100));
  }
  for (const el of doc.querySelectorAll("h1,h2,h3,h4,h5,h6,button,li,summary")) {
    if (/\p{Emoji_Presentation}|\uFE0F|\u20E3/u.test(el.textContent)) problems.push(el.textContent.slice(0, 80));
  }
  const imageURL = /(?:url|(?:-webkit-)?image-set)\s*\(/i;
  for (const el of doc.querySelectorAll("[src],[srcset],[style],style")) {
    if (/\.(gif|apng)\b|data:image\/gif/i.test(el.outerHTML.split(">")[0]) ||
        el.hasAttribute("srcset") || imageURL.test(el.getAttribute("style") || "") ||
        (el.localName === "style" && imageURL.test(el.textContent))) problems.push(el.localName);
  }
  return problems;
}

function viewViolations() {
  const problems = [];
  for (const view of document.querySelectorAll("[data-product-view]")) {
    if (view.querySelector("img,picture,video,canvas,object,embed,iframe,image")) problems.push(view.dataset.productView);
    for (const el of [view, ...view.querySelectorAll("*")]) {
      if ([null,"::before","::after"].some(pseudo => getComputedStyle(el,pseudo).backgroundImage !== "none")) {
        problems.push(el.outerHTML.slice(0,80));
      }
    }
    const controls = 'button,a,input,select,textarea,summary,[onclick],[tabindex]:not([tabindex="-1"]),[role=button],[role=link],[role=switch],[role=tab],[role=checkbox]';
    for (const el of view.querySelectorAll(controls)) {
      if (!el.matches("button,a[href],input") || !(el.getAttribute("aria-label") || el.textContent.trim() ||
          [...(el.labels || [])].some(label => label.textContent.trim()) ||
          document.getElementById(el.getAttribute("aria-labelledby"))?.textContent.trim())) {
        problems.push(el.outerHTML.slice(0,80));
      }
    }
  }
  return problems;
}

export function controlRequestUrls(requestEvents, before, icons) {
  // Chromium's favicon downloader uses an uninitiated Other request. Page image
  // loads use Image even when a stylesheet names the very same URL.
  return requestEvents
    .slice(before)
    .filter(event => !(event.type === "Other" && event.initiator?.type === "other" &&
      icons.has(event.request.url)))
    .map(event => event.request.url);
}

export async function checkLivePage({send, evaluate, navigate, point, text, visible, requestEvents, errors}, mode, fixture) {
  await navigate();
  if (mode === "pictures") {
    const root = join(dirname(fixture), "next");
    const pages = readdirSync(root, {recursive:true}).filter(file => /(^|\/)index\.html$/.test(file));
    assert.ok(pages.length >= 40);
    const css = JSON.stringify(readFileSync(join(root, "next.css"), "utf8"));
    const images = await evaluate(`(() => {
      const sheet = new CSSStyleSheet();
      sheet.replaceSync(${css});
      function imageRules(rules) {
        return [...rules].flatMap(rule => rule.cssRules ? imageRules(rule.cssRules) :
          rule.type !== CSSRule.FONT_FACE_RULE && /(?:url|image-set)\\s*\\(/i.test(rule.cssText) ? [rule.cssText] : []);
      }
      return imageRules(sheet.cssRules);
    })()`);
    assert.deepEqual(images, [], "the preview has no stylesheet image assets");
    for (const page of pages) {
      const html = JSON.stringify(readFileSync(join(root,page), "utf8"));
      const inspect = "(" + pictureViolations + ")(new DOMParser().parseFromString(" + html + ",'text/html'))";
      assert.deepEqual(await evaluate(inspect), [], page);
    }
    assert.deepEqual(await evaluate("(" + pictureViolations + ")(document)"), []);
    assert.deepEqual(await evaluate(`[...document.querySelectorAll("svg")].filter(icon => {
      const style = getComputedStyle(icon), limit = icon.closest(".feature-card h3") ? 28 : 24;
      return [style.width,style.height].map(parseFloat).some(size => !(size >= 16 && size <= limit)) ||
        [...icon.children].some(child => {
          const paint = getComputedStyle(child);
          return paint.fill !== "none" || parseFloat(paint.strokeWidth) !== 2 || paint.stroke !== paint.color;
        });
    }).map(icon => icon.outerHTML)`), []);
    return;
  }

  assert.deepEqual(await evaluate("(" + viewViolations + ")()"), []);
  assert.equal(await evaluate('document.querySelectorAll("[data-product-view]").length'), 12);
  await evaluate('document.documentElement.style.scrollBehavior="auto"');
  // Settle fonts and every lazy page image before counting control requests; Chromium's
  // favicon downloader may still fetch <link rel="icon"> asynchronously after Page.loadEventFired.
  const icons = new Set(
    await evaluate('[...document.querySelectorAll("link[rel~=icon]")].map(el => el.href)')
  );
  await evaluate(`Promise.all([
    document.fonts.ready,
    ...Array.from(document.images, picture => new Promise(done => {
      picture.onload = picture.onerror = done;
      picture.loading = "eager";
      if (picture.complete) done();
    })),
  ])`);
  const before = requestEvents.length;
  const visited = new Set();
  async function act(selector) {
    const view = selector.split(" ")[0];
    const previous = await text(view);
    await point(selector);
    assert.notEqual(await text(view), previous, selector + " changes visible content");
    visited.add(selector);
  }
  const clock = "#feature-1 [data-clock]";
  await act(clock);
  assert.equal(await text(clock), "Play");
  await act(clock);
  const oldClock = await text(".live-stream");
  await new Promise(resolve => setTimeout(resolve, 1350));
  assert.notEqual(await text(".live-stream"), oldClock, "visible agent clocks advance");
  await act("#feature-2 [data-airgap]");
  assert.ok(await visible("#feature-4 [data-net-on]"));
  assert.equal(await visible("#feature-4 [data-net-off]"), false);
  await act("#feature-4 [data-airgap]");
  assert.ok((await text("#feature-2")).includes("Web tools available"));

  for (const id of ["night-t1","night-t2","night-t3","fetch-1","fetch-2","definition","callers","desktop-diff"]) {
    const card = await evaluate('document.getElementById('+JSON.stringify(id)+').closest("article").id');
    const wasOpen = await visible("#"+id);
    await act("#"+card+' [aria-controls="'+id+'"]');
    assert.equal(await visible("#"+id), !wasOpen);
    if (id.startsWith("night-")) {
      assert.match(await text("#"+id), /Branch not merged/);
      assert.match(await text("#"+id), /pytest tests\/test_\w+\.py -q/);
    }
  }
  for (const id of ["#feature-4","#feature-5"]) {
    const selector = id+" input";
    await point(selector);
    await send("Input.insertText", {text:"missing-symbol"});
    assert.ok(await visible(id+" [data-empty]"));
    await evaluate('document.activeElement.value="";document.activeElement.dispatchEvent(new Event("input",{bubbles:true}))');
    assert.equal(await visible(id+" [data-empty]"), false);
    visited.add(selector);
  }
  for (const index of [1,2]) {
    await act("#feature-6 [data-verdict]:nth-child("+index+")");
    assert.match(await text("#feature-6 [data-verdict-text]"), index === 1 ? /approved/ : /declined/);
    await act("#feature-6 [data-undo]");
  }
  for (const tab of [2,3,4,1]) await act("#surfaces #terminal-tab-"+tab);
  for (const name of ["web","desktop","phone","remote"]) {
    await evaluate('document.querySelector(' + JSON.stringify('input[name=surface-view][value="'+name+'"]') + ').click()');
    await act('#surfaces [aria-controls="surface-'+name+'"]');
  }
  const covered = [...visited].map(s => "document.querySelector("+JSON.stringify(s)+")").join(",");
  assert.deepEqual(await evaluate('Array.from(document.querySelectorAll("[data-product-view]:not([data-product-view=workspace]) :is(button,input,a)")).filter(el=>!['+covered+'].includes(el)).map(el=>el.outerHTML)'), []);
  assert.deepEqual(controlRequestUrls(requestEvents, before, icons), [],
    "product controls must operate offline");
  assert.deepEqual(errors, []);
}
