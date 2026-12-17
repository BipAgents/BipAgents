// Judge the resolved control, never a page's prose or the model's instructions.
const finalPayment = e => {
  const button = e?.closest('button,[role=button],input[type=submit],input[type=button],input[type=image],a[href]');
  if (!button || button.disabled || button.getAttribute('aria-disabled') === 'true') return false;
  // A hosted checkout often starts with a link labelled "Pay". Keep guarding
  // scripted buttons and placeholder links which do not open another page.
  const raw = (button.getAttribute('href') || '').trim();
  if (button.matches('a[href]') && raw && !raw.startsWith('#') && /^https?:$/.test(button.protocol) &&
      button.href.split('#')[0] !== button.ownerDocument.URL.split('#')[0] && !button.hasAttribute('onclick')) return false;
  if (button.matches('[role=tab],[role=radio],[role=option]')) return false;
  const final = /^(?:(?:commander|confirmer|reserver|valider) et payer|payer(?: maintenant| ma commande)?|pay(?: now)?|(?:confirm|book) and pay|confirm (?:your )?(?:booking|reservation)|place (?:your )?order|confirmer la reservation|jetzt (?:bezahlen|zahlungspflichtig bestellen)|zahlungspflichtig bestellen|pagar(?: ahora)?|paga ora|nu betalen)(?:\s*[:–-]?\s*[(]?(?:€|£|[$]|eur|usd|gbp)?\s*\d[\d .,]*\s*(?:€|£|[$]|eur|usd|gbp)?[)]?)?$/i;
  // A product's buy-now shortcut can still lead to a cart. Only classify
  // this ambiguous wording on an actual form submission.
  const submit = button.form && (button.type === 'submit' || button.type === 'image');
  return [button.innerText, button.getAttribute('aria-label'), button.alt,
          button.tagName === 'INPUT' && button.value].some(label => label &&
    ((submit && /^(?:acheter maintenant|buy now)$/i.test(label.trim())) ||
     final.test(label.normalize('NFD').replace(/[\u0300-\u036f]/g, '').replace(/\s+/g,' ').trim())));
};
const enterPayment = e => {
  if (finalPayment(e)) return true;
  if (!e?.form || e.tagName !== 'INPUT' || !['text','email','tel','search','url','password','number'].includes(e.type)) return false;
  return finalPayment([...e.form.elements].find(b => b.type === 'submit' || b.type === 'image'));
};
