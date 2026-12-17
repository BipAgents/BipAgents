// Chrome's AX name is checked before dispatch. During trusted events we also
// need synchronous evidence, including labels overridden in the AX tree (e.g.
// a title on an arrow button). Never treat a text field's value as its name.
const paymentSelector = 'button,[role=button],input[type=submit],input[type=button],input[type=image],a[href]';
const paymentButton = e => e?.closest(paymentSelector);
const paymentLabels = (button, generated = true) => {
  const labels = [button.innerText, button.getAttribute('aria-label'), button.getAttribute('title'),
    button.getAttribute('alt')];
  if (button.matches('input[type=submit],input[type=button],input[type=image]')) labels.push(button.value);
  const ids = button.getAttribute('aria-labelledby');
  if (ids) {
    const root = button.getRootNode();
    const refs = ids.trim().split(/\s+/).map(id => root.getElementById(id)).filter(Boolean);
    labels.push(refs.map(e => e.getAttribute('aria-label') || e.getAttribute('alt') || e.innerText || e.textContent).join(' '));
  }
  if (button.childElementCount) {
    for (const e of button.querySelectorAll('img[alt],[aria-label],svg title'))
      labels.push(e.getAttribute('alt') || e.getAttribute('aria-label') || e.textContent);
  }
  if (generated) {
    if (button.labels?.length) labels.push([...button.labels].map(e => e.innerText || e.textContent).join(' '));
    const content = pseudo => {
      const css = button.ownerDocument.defaultView.getComputedStyle(button, pseudo).content;
      return [...css.matchAll(/"((?:[^"\\]|\\.)*)"/g)].map(m => m[1]).join(' ');
    };
    const before = content('::before'), after = content('::after');
    labels.push(before, after, [before, button.innerText, after].join(' '));
  }
  return labels.filter(Boolean);
};
const paymentText = s => s.normalize('NFD').replace(/[\u0300-\u036f]/g, '').replace(/\s+/g,' ').trim();
const finalPayment = (e, paymentStep = false, axName = '', scanning = false) => {
  const button = scanning ? e : paymentButton(e);
  if (!button) return false;
  const final = /^(?:(?:commander|confirmer|reserver|valider) et payer|payer(?: maintenant| ma commande)?|pay(?: now)?|(?:confirm|book) and pay|confirm (?:your )?(?:booking|reservation)|place (?:your )?order|(?:order|book) now|confirm purchase|complete (?:order|purchase|booking)|confirmer (?:la reservation|la commande|ma commande)|jetzt (?:bezahlen|zahlungspflichtig bestellen)|zahlungspflichtig bestellen|pagar(?: ahora)?|paga ora|nu betalen)(?:\s*[:–-]?\s*[(]?(?:€|£|[$]|eur|usd|gbp)?\s*\d[\d .,]*\s*(?:€|£|[$]|eur|usd|gbp)?[)]?)?$/i;
  // For a plain text-only candidate the page scan needs no attribute
  // arrays, style lookups or URL resolution. The actual hit always takes
  // the complete path, including AX and generated content.
  if (scanning && !button.childElementCount && button.tagName !== 'INPUT' &&
      !button.hasAttribute('aria-label') && !button.hasAttribute('aria-labelledby') &&
      !button.hasAttribute('title') && !button.hasAttribute('alt')) {
    const text = paymentText(button.innerText || '');
    if (text && !final.test(text) && !/^(?:acheter maintenant|buy now)$/i.test(text)) return false;
  }
  // A hosted checkout often starts with a link labelled "Pay". Keep guarding
  // scripted buttons and placeholder links which do not open another page.
  const raw = (button.getAttribute('href') || '').trim();
  if (button.matches('a[href]') && raw && !raw.startsWith('#') && /^https?:$/.test(button.protocol) &&
      button.href.split('#')[0] !== button.ownerDocument.URL.split('#')[0] && !button.hasAttribute('onclick')) return false;
  if (!button.form && button.matches('[role=tab],[role=radio],[role=option]')) return false;
  const submit = button.form && (button.type === 'submit' || button.type === 'image');
  // On large pages avoid pseudo-style resolution for every named row button.
  // Always read it on the actual target, even when it has visible text.
  const names = paymentLabels(button, !scanning || !button.innerText).concat(axName).map(paymentText);
  if (names.some(s => final.test(s) || (submit && /^(?:acheter maintenant|buy now)$/i.test(s)))) return true;
  if (!paymentStep) return false;
  // Ambiguous submitters and icon-only actions at the payment step need confirmation.
  // Keep explicit navigation to the next step and order edits under their own guards.
  if (names.some(s => /^(?:continue to payment|continuer vers le paiement|passer au paiement|back|retour)$/i.test(s))) return false;
  return !!submit || names.some(s => /^(?:confirm|confirmer|commander|valider|reserver|book|buy now|acheter maintenant|passer la commande|submit|finish|proceed|continue|continuer|next|suivant|validate|ok|finaliser|terminer)$/i.test(s)) ||
    !names.some(s => /[\p{L}\p{N}]{2}|^[+−-]$/u.test(s));
};
// form.elements omits image inputs. The default submitter can be outside
// the form, and its formaction overrides the form's destination.
const defaultSubmitter = e => {
  if (!e?.form || e.tagName !== 'INPUT' || !['text','email','tel','search','url','password','number','date','month','week','time','datetime-local'].includes(e.type)) return null;
  return [...e.getRootNode().querySelectorAll('button,input[type=submit],input[type=image]')]
    .find(b => b.form === e.form && (b.type === 'submit' || b.type === 'image')) || null;
};
const enterPayment = e => finalPayment(e) || finalPayment(defaultSubmitter(e));
