// A navigation or focus transfer can route a trusted key to another document.
// Only the isolated world holding the checked node may accept this gesture.
(key => {
  globalThis.__bipKeyShield?.abort();
  const controller = globalThis.__bipKeyShield = new AbortController();
  const cancel = event => {
    if (!event.isTrusted || event.key !== key || globalThis.__bipKey) return;
    event.preventDefault();
    event.stopImmediatePropagation();
  };
  for (const type of ['keydown','keypress','keyup']) {
    window.addEventListener(type, cancel, {capture:true, passive:false, signal:controller.signal});
  }
  setTimeout(() => controller.abort(), 1000);
})
