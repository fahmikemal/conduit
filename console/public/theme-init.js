// Applies the light/dark theme before first paint (an external file: the console's CSP
// allows no inline script). A saved choice wins; otherwise the system preference applies.
try {
  var saved = localStorage.getItem("conduit.theme");
  var dark = saved ? saved === "dark" : matchMedia("(prefers-color-scheme: dark)").matches;
  document.documentElement.dataset.theme = dark ? "dark" : "light";
} catch (e) {
  /* storage unavailable: CSS defaults to light until the app decides */
}
