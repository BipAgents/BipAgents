// The frame may commit a navigation between arming and Chrome processing
// input. A new document cannot inherit the original target or its approval.
// Only installed for the duration of a dispatch. A subsequent verified
// gesture in this world disarms it even if the previous click navigated.
// Also armed around a frame that gets the press: the page itself never sees
// that press, unless something was laid over the frame meanwhile.
((x, y, life = 1000) => {
  const controller = globalThis.__bipNewDocument = new AbortController();
  const cancel = event => {
    if (!event.isTrusted || event.button !== 0 || globalThis.__bipClick) return;
    if (window === top && (Math.abs(event.clientX - x) >= 1 || Math.abs(event.clientY - y) >= 1)) return;
    event.preventDefault();
    event.stopImmediatePropagation();
  };
  for (const type of ['pointerdown','mousedown','pointerup','mouseup','click']) {
    window.addEventListener(type, cancel, {capture:true, passive:false, signal:controller.signal});
  }
  setTimeout(() => controller.abort(), life);
})
