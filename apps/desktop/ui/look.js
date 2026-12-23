// What the drawings need to know about the page and the screen they are on.

export const reducedMotion = matchMedia("(prefers-reduced-motion: reduce)");

const styled = (element, name) => getComputedStyle(element).getPropertyValue(name).trim();

/** The inks of the current theme, as the style sheet gives them to `element`. */
export function inksOf(element) {
  const [paper, ink, line, noise] = ["--paper", "--ink", "--line", "--noise"].map((name) => styled(element, name));
  return { paper, ink, line, noise };
}

/** The share of the width at which the threshold stands. */
export const axisOf = (element) => parseFloat(styled(element, "--axis")) / 100;

/** Between two colours written as #rrggbb; `share` of the second. */
export function mix(from, to, share) {
  const channel = (colour, at) => parseInt(colour.slice(at, at + 2), 16);
  const mixed = [1, 3, 5].map((at) => Math.round(channel(from, at) + (channel(to, at) - channel(from, at)) * share));
  return `rgb(${mixed.join(" ")})`;
}

/** Call `lay` whenever `element` changes its size, is hidden or shown, or moves to a screen with other pixels. */
export function whenLaidOut(element, lay) {
  new ResizeObserver(lay).observe(element);
  const watchDensity = () => {
    const density = matchMedia(`(resolution: ${devicePixelRatio}dppx)`);
    density.addEventListener("change", () => (lay(), watchDensity()), { once: true });
  };
  watchDensity();
}
