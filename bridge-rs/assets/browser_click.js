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
  // Card field classification reads DOM metadata only. Reuse it for this
  // gesture until any mutation, including one earlier in the same event.
  // Visibility, frames, button names and the hit are always checked live.
  let fieldCache = new WeakMap();
  const invalidate = () => { fieldCache = new WeakMap(); };
  const observer = new MutationObserver(invalidate);
  const screen = () => {
    if (observer.takeRecords().length) invalidate();
    return readScreen({point, indexed, element:el, fieldCache});
  };
  const initial = screen();
  const checkout = parentCheckout || initial.checkout || initial.contactStep;
  const paymentStep = parentCheckout ? 'pay' : initial.paymentStep;
  if (finalPayment(el, paymentStep) || finalPayment(sendControl(el), paymentStep)) return {payment:true};
  const checkbox = el.matches('input[type=checkbox]');
  const checked = checkbox && el.checked;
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
    // Chrome toggles a checkbox before dispatching its trusted click.
    // Compare the label under the original state, just as for Space.
    if (checkbox) {
      if (el.checked !== (event?.type === 'click' ? !checked : checked)) return false;
      now.terms = checked ? '' : label(el);
    }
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
  observer.observe(doc, {subtree:true, attributes:true, characterData:true, childList:true});
  const controller = new AbortController();
  const dispose = () => {
    clearTimeout(timer);
    observer.disconnect();
    controller.abort();
    delete globalThis.__bipClick;
  };
  // Fallback cleanup if the CDP connection goes away during the gesture. Long after the bridge itself gives up (10 s for
  // one answer): on a busy machine the click came after 3 s, on a page that had changed, and nothing checked it any more.
  const timer = setTimeout(dispose, 15000);
  // An edit or an ambiguous confirmation can become unsafe during
  // pointerup or mouseup. Decide in trusted click capture, after both.
  const parentGuard = !main && (initial.frameEdit || finalPayment(el, 'pay') || finalPayment(sendControl(el), 'pay'));
  const activation = frameActivation(receipt);
  const guard = event => {
    if (!event.isTrusted || event.button !== 0) return;
    let allow = false;
    try {
      if (blocked || !valid(event)) return;
      if (event.type === 'pointerdown') {
        // A button can act on the press itself.
        if (parentGuard && !activation.check()) return;
        down = true;
      }
      if (!down) return;
      if (event.type === 'pointerup') up = true;
      if (event.type === 'click') {
        if (!up) return;
        if (parentGuard && !activation.check()) return;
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
    approve:activation.approve,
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
  return parentGuard ? {...initial, parentGuard} : initial;
})
