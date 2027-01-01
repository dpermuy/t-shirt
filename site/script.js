"use strict";
document.documentElement.classList.add("js");

// The app's themes: background, text and accent, as in core/src/theme.rs.
const THEMES = [
  ["Default", "#1e1e1e", "#f2f2f2", "#9956a3"],
  ["Warm Clay", "#442f29", "#e7e0de", "#7ebab5"],
  ["Academic", "#0400a6", "#f5be41", "#ffffff"],
  ["Red and Pink", "#cc2b1d", "#f4b9c1", "#ffffff"],
  ["Green", "#4aa43c", "#000000", "#cc2b1d"],
  ["UPS", "#734214", "#f2a93b", "#ffffff"],
  ["Johanna", "#d6fefd", "#4956e9", "#3246c1"],
  ["Robbie", "#4aa43c", "#f5be41", "#cc2b1d"],
  ["Iris", "#de34bc", "#1411e8", "#f7f753"],
  ["Fiona", "#353d30", "#9eadcf", "#d74528"],
  ["Will", "#be2b20", "#171712", "#86ac35"],
  ["Jennie", "#000000", "#ffffff", "#ce3160"],
  ["Michael", "#ffffff", "#0400a6", "#cc2b1d"],
  ["Peter", "#5cc9a5", "#d32ddf", "#ffff7f"],
  ["Violette", "#000000", "#cc2b1d", "#00007a"],
  ["Calloway", "#4983c9", "#cc2b1d", "#f5be41"],
  ["Donut", "#ffffff", "#ed7138", "#5f3a1f"],
  ["Cameron", "#efead8", "#f6c543", "#000000"],
  ["Dakota", "#18013c", "#b9fd4f", "#000000"],
  ["Caroline", "#80271b", "#d0ccdb", "#f4edf0"],
  ["Blake", "#6a4f3a", "#8efc5b", "#eb489e"],
  ["Amber", "#1f1510", "#ddb07c", "#d98032"],
];
const parts = (hex) => [1, 3, 5].map((at) => parseInt(hex.slice(at, at + 2), 16));
const hex = (color) => "#" + color.map((part) => Math.round(part).toString(16).padStart(2, "0")).join("");
const mix = (a, b, share) => a.map((part, index) => part + (b[index] - part) * share);
const light = (color) => {
  const [r, g, b] = color.map((part) => part / 255).map((v) => v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4);
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
};
const contrast = (a, b) => (Math.max(light(a), light(b)) + 0.05) / (Math.min(light(a), light(b)) + 0.05);
const BLACK = [0, 0, 0], WHITE = [255, 255, 255];
const clearest = (on) => contrast(BLACK, on) > contrast(WHITE, on) ? BLACK : WHITE;
/** The color, moved toward black or white until it can be read on another. */
function legible(color, on, wanted) {
  for (let step = 0; step <= 100; step++) {
    const now = mix(color, clearest(on), step / 100);
    if (contrast(now, on) >= wanted) return now;
  }
  return clearest(on);
}
function colorsOf([name, ...colors]) {
  const [page, text, accent] = colors.map(parts);
  const words = legible(text, page, 7);
  return {
    // Large text keeps the theme's own color, as in the app, which tells Robbie from Green.
    page, text: words, display: legible(text, page, 1.8), accent: legible(accent, page, 1.6),
    side: name === "Default" ? parts("#282828") : mix(page, words, 0.045),
    link: legible(accent, page, 5),
  };
}
function wear(name) {
  const theme = THEMES.find((theme) => theme[0] === name) ?? THEMES[0];
  const colors = colorsOf(theme), { style } = document.documentElement;
  for (const [key, color] of Object.entries(colors)) style.setProperty("--" + key, hex(color));
  style.setProperty("--on-accent", hex(clearest(colors.accent)));
  style.colorScheme = light(colors.page) < 0.2 ? "dark" : "light";
  document.querySelector('meta[name="theme-color"]').content = hex(colors.side);
  for (const button of document.querySelectorAll("#swatches button")) button.ariaPressed = String(button.title === theme[0]);
}
const saved = () => { try { return localStorage.theme; } catch { return undefined; } };
if (saved()) wear(saved());

addEventListener("DOMContentLoaded", () => {
  const menu = document.querySelector(".menu"), nav = document.querySelector("nav");
  const open = (isOpen) => menu.setAttribute("aria-expanded", String(isOpen));
  menu.addEventListener("click", () => open(menu.getAttribute("aria-expanded") === "false"));
  nav.addEventListener("click", (event) => event.target.closest("a") && open(false));
  addEventListener("keydown", (event) => {
    if (event.key !== "Escape" || menu.getAttribute("aria-expanded") === "false") return;
    open(false);
    menu.focus();
  });

  const swatches = document.querySelector("#swatches");
  for (const theme of swatches ? THEMES : []) {
    const button = document.createElement("button"), colors = colorsOf(theme);
    button.type = "button";
    button.title = button.ariaLabel = theme[0];
    for (const [key, color] of [["--a", colors.page], ["--b", colors.display], ["--c", colors.link]]) button.style.setProperty(key, hex(color));
    button.addEventListener("click", () => {
      wear(theme[0]);
      try { localStorage.theme = theme[0]; } catch { /* Then it is only for this visit. */ }
    });
    swatches.append(button);
  }
  if (swatches) wear(saved());

  // Clips play while they can be seen, unless somebody paused them or wants less motion.
  const isCalm = matchMedia("(prefers-reduced-motion: reduce)").matches;
  const seen = new IntersectionObserver((entries) => {
    for (const { target, isIntersecting } of entries) {
      if (!isIntersecting) target.pause();
      else if (!target.parentElement.classList.contains("paused")) target.play().catch(() => {});
    }
  }, { threshold: 0.35 });
  for (const video of document.querySelectorAll("video")) {
    const clip = document.createElement("div"), button = document.createElement("button");
    clip.className = "clip";
    button.className = "pause";
    button.type = "button";
    video.replaceWith(clip);
    clip.append(video, button);
    const set = (isPaused) => {
      clip.classList.toggle("paused", isPaused);
      button.textContent = isPaused ? "Play" : "Pause";
    };
    set(isCalm);
    button.addEventListener("click", () => {
      set(!clip.classList.contains("paused"));
      if (clip.classList.contains("paused")) video.pause();
      else video.play().catch(() => {});
    });
    seen.observe(video);
  }

  // The row of what is being read is the selected one, as in the app.
  const rows = [...nav.querySelectorAll('a[href^="#"]')].filter((row) => row.hash !== "#tees");
  const mark = () => {
    const isAtEnd = innerHeight + scrollY >= document.body.scrollHeight - 4;
    const passed = rows.filter((row) => document.querySelector(row.hash).getBoundingClientRect().top < innerHeight * 0.4);
    const current = isAtEnd ? rows.at(-1) : passed.at(-1) ?? rows[0];
    for (const row of rows) row === current ? row.setAttribute("aria-current", "true") : row.removeAttribute("aria-current");
  };
  if (rows.length) {
    let isWaiting = false;
    addEventListener("scroll", () => {
      if (isWaiting) return;
      isWaiting = true;
      requestAnimationFrame(() => { isWaiting = false; mark(); });
    }, { passive: true });
    mark();
  }
});
