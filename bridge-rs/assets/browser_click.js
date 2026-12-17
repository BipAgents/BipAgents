// Executed in the isolated world that holds Chrome's innermost hit. A click
// does not bubble out of an iframe. A closed shadow tree retargets it to the
// host, so also hit-test in the original root, even under pointer capture.
(({point, indexed, main, receipt, parentCheckout}) => {
  const {node, button, stamp, info} = globalThis.__bipHit;
  delete globalThis.__bipHit;
  const el = node.deref();
  const root = el?.getRootNode();
  const target = main ? globalThis.__bipTarget?.deref() : el;
  const validTarget = main ? globalThis.__bipTargetValid : () => true;
  const screen = () => readScreen({point, indexed, element:el, parentCheckout});
  const initial = screen();
  const checkout = parentCheckout || initial.checkout || initial.contactStep;
  const paymentStep = parentCheckout || initial.paymentStep;
  if (finalPayment(el, paymentStep) || finalPayment(sendControl(el), paymentStep)) return {payment:true};
  const expected = JSON.stringify(initial);
  const doc = document;
  // At window, composedPath hides everything inside a closed shadow root.
  let recipient = el;
  for (let r = root; r?.host; r = r.host.getRootNode()) {
    if (r.mode === 'closed') recipient = r.host;
  }
  let blocked = false, down = false, up = false;
  const valid = event => {
    const pressed = down && !checkout && !indexed;
    if (document !== doc || !el?.isConnected || !target?.isConnected || !validTarget(initial, pressed)) return false;
    if (event && (event.composedPath()[0] !== recipient ||
        (point && (Math.abs(event.clientX - point[0]) >= 1 || Math.abs(event.clientY - point[1]) >= 1)))) return false;
    const pos = point || [event?.clientX, event?.clientY];
    if (point || event) {
      if (root.elementFromPoint(...pos) !== el) return false;
      if (main && document.elementFromPoint(...pos) !== globalThis.__bipTopHit?.deref()) return false;
    }
    if (button !== (paymentButton(el) || paymentButton(sendControl(el)) || null)) return false;
    const now = clickInfo(el);
    if (now.payment || !sameClick(el, stamp, pressed) || info !== JSON.stringify(now)) return false;
    const state = screen();
    if (pressed && state.screen[1] !== initial.screen[1]) {
      // Ignore timestamp-only history updates, never a new route or offer.
      const stable = href => {
        const url = new URL(href);
        for (const k of ['t','timestamp']) if (/^\d{10,13}$/.test(url.searchParams.get(k))) url.searchParams.delete(k);
        return url.href;
      };
      if (stable(state.screen[1]) === stable(initial.screen[1])) state.screen[1] = initial.screen[1];
    }
    return JSON.stringify(state) === expected;
  };
  if (!valid()) return null;

  globalThis.__bipClick?.dispose();
  globalThis.__bipNewDocument?.abort();
  const controller = new AbortController();
  const dispose = () => {
    clearTimeout(timer);
    controller.abort();
    delete globalThis.__bipClick;
  };
  // Fallback cleanup if the CDP connection goes away during the gesture.
  const timer = setTimeout(dispose, 3000);
  const guard = event => {
    if (!event.isTrusted || event.button !== 0) return;
    let allow = false;
    try {
      if (blocked || !valid(event)) return;
      if (event.type === 'pointerdown') down = true;
      if (!down) return;
      if (event.type === 'pointerup') up = true;
      if (event.type === 'click') {
        if (!up) return;
        // A successful click can navigate away before the CDP reply.
        globalThis.__bipClickReceipt(receipt);
        globalThis.__bipLastClick = receipt;
        dispose();
      }
      allow = true;
    } finally {
      if (!allow) {
        blocked = true;
        event.preventDefault();
        event.stopImmediatePropagation();
      }
    }
  };
  for (const type of ['pointerdown','mousedown','pointerup','mouseup','click']) {
    window.addEventListener(type, guard, {capture:true, passive:false, signal:controller.signal});
  }
  // Only accept an early observation if the page stopped propagation
  // before our guard, never if the guard itself rejected the event.
  let seen = false;
  globalThis.__bipClick = {
    dispose, ready:() => down && !blocked && valid(),
    observe(event) {
      seen = event.isTrusted && event.button === 0 && down && up && !blocked &&
        event.composedPath()[0] === recipient &&
        (!point || (Math.abs(event.clientX - point[0]) < 1 && Math.abs(event.clientY - point[1]) < 1));
    },
    delivered(token) {
      // document.open() clears the capture listeners after observe() ran.
      if (token !== receipt || !seen || blocked || document !== doc || !el.isConnected) return false;
      dispose();
      return true;
    },
  };
  return initial;
})
