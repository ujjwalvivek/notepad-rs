// Runs before the first paint: marks JS as on, hides the static desk tile, and decides
// whether the rail starts pinned (your last choice, else pinned when the screen has room
// for rail and page), so the layout never jumps.
(() => {
  const d = document.documentElement;
  let s = null;
  try { s = localStorage.getItem("np-rail"); } catch {}
  d.classList.add("js");
  // desk.js draws the desk on a canvas; hide the static tile from the first paint so the
  // two never swap in front of you.
  if (window.HTMLCanvasElement) d.classList.add("desk-on");
  if (s ? s === "pin" : innerWidth >= 1420) d.classList.add("pinned");
})();
