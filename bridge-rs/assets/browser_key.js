// Arm on Chrome's actual focused node, in its own document and isolated world.
// Enter can click during keydown and Space during keyup. A field can click a
// different, implicit submitter. Keep guarding through the resulting submit.
((el, key, typed, receipt) => {
  const doc = document, root = el.getRootNode(), form = el.form;
  const enter = key === 'Enter';
  const implicit = () => enter ? defaultSubmitter(el) : null;
  const submitter = implicit();
  const button = submitter || paymentButton(el);
  const target = readTarget();
  if (submitter) target.enter = sendHost(form, submitter);
  const editable = () => !paymentButton(el) && (el.isContentEditable || el.tagName === 'TEXTAREA' ||
    (el.tagName === 'INPUT' && ['text','search','email','tel','url','password'].includes(el.type)));
  const textSpace = !enter && editable();
  const screen = () => readScreen({element:el, submitter});
  const initial = textSpace ? null : screen();
  if (initial && (finalPayment(button, initial.paymentStep) || (['pay','open'].includes(initial.paymentStep) && enter && form && !button))) target.payment = true;
  if (initial?.frameEdit) target.frameEdit = true;
  if (initial?.orderChange) target.orderChange = true;
  if (typed && el !== globalThis.__bipTyped?.deref()) target.moved = true;
  if (target.moved || target.orderChange || target.payment || (enter && target.enterPayment)) return target;

  // Enter can activate an implicit submitter. Space in an editor is
  // text, and a key handler may suppress native activation altogether.
  if (window !== top && !textSpace && (initial.frameEdit || finalPayment(button, 'pay') || (enter && form && !button))) {
    target.parentGuard = true;
  }
  const activation = frameActivation(receipt);
  const stamp = () => JSON.stringify([clickStamp(el), submitter && clickStamp(submitter),
    form?.action, form?.method, button?.formAction, button?.formMethod]);
  const checkbox = el.matches('input[type=checkbox]');
  const checked = checkbox && el.checked;
  const start = textSpace ? null : stamp(), expected = JSON.stringify(initial);
  const focused = () => {
    for (let node = el; node; node = node.getRootNode().host) {
      if (node.getRootNode().activeElement !== node) return false;
    }
    return true;
  };
  const valid = type => {
    if (doc !== document || !el.isConnected || el.getRootNode() !== root || !focused()) return false;
    // Typing may update both the editor contents and the search URL. It
    // never authorizes a click or submission, even from a key listener.
    if (textSpace) return type !== 'click' && type !== 'submit' && editable();
    if (el.form !== form || implicit() !== submitter || paymentButton(el) !== (submitter ? null : button) ||
        stamp() !== start || finalPayment(button) || JSON.stringify(screen()) !== expected) return false;
    const now = readTarget();
    // Chrome toggles the box before firing its trusted click. Check the
    // original label even when readTarget now sees a checked box.
    if (checkbox) {
      if (el.checked !== (type === 'click' ? !checked : checked)) return false;
      now.terms = checked ? '' : label(el).slice(0, 300);
    }
    if (submitter) now.enter = sendHost(form, submitter);
    return now.found && !now.payment && (!enter || (!now.enterPayment && !now.card)) &&
      now.terms === target.terms && now.send === target.send && (!enter || now.enter === target.enter);
  };
  globalThis.__bipKey?.dispose();
  const controller = new AbortController();
  const dispose = () => {
    clearTimeout(timer);
    controller.abort();
    delete globalThis.__bipKey;
  };
  const timer = setTimeout(dispose, 15000);  // as browser_click.js
  let blocked = false, down = false, up = false, activated = false;
  const guard = event => {
    if (!event.isTrusted) return;
    let allow = false;
    try {
      if (blocked || !valid(event.type)) return;
      const type = event.type;
      if (type === 'submit') {
        if (!down || (!enter && !button) || event.target !== form || event.submitter !== (submitter || (button?.form ? button : null))) return;
      } else {
        const recipient = type === 'click' ? (button || el) : el;
        // A closed root hides its contents from the window. Check the real
        // recipient again in that root. Submit does not cross a shadow boundary.
        let visible = recipient;
        if (event.currentTarget === window) {
          for (let r = root; r.host; r = r.host.getRootNode()) if (r.mode === 'closed') visible = r.host;
        }
        if (event.composedPath()[0] !== visible) return;
        if (type === 'click') {
          if (!down || (!enter && !up)) return;
        } else {
          if (event.key !== key) return;
          if (type === 'keydown') down = true;
          if (!down) return;
          if (type === 'keyup') up = true;
        }
      }
      if (type === 'click' || type === 'submit') {
        // A single activation can be observed at the window, shadow
        // root and form. Only the first delivery starts the handoff.
        if (!activated && target.parentGuard && !activation.check()) return;
        activated = true;
        globalThis.__bipClickReceipt(receipt);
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
  for (const type of ['keydown','keypress','keyup','click','submit']) {
    const options = {capture:true, passive:false, signal:controller.signal};
    window.addEventListener(type, guard, options);
    if (root !== doc) root.addEventListener(type, guard, options);
  }
  globalThis.__bipKey = {
    button, dispose, approve:activation.approve,
    ready:() => !blocked && valid(),
    release:() => down && !blocked && valid(),
    result:() => !blocked && down && (up || activated),
  };
  return target;
})
