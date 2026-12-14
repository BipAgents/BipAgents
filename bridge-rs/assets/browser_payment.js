// Judge the resolved control, never a page's prose or the model's instructions.
const finalPayment = e => {
  const button = e?.closest('button,[role=button],input[type=submit],input[type=button],input[type=image],a[href]');
  if (!button || button.disabled || button.getAttribute('aria-disabled') === 'true') return false;
  if (button.matches('[role=tab],[role=radio],[role=option]')) return false;
  const final = /^(?:(?:commander|confirmer|reserver|valider) et payer|payer(?: maintenant| ma commande)?|pay(?: now)?|confirm and pay|place order|jetzt (?:bezahlen|zahlungspflichtig bestellen)|zahlungspflichtig bestellen|pagar(?: ahora)?|paga ora|nu betalen)(?:\s*[:–-]?\s*[(]?(?:€|£|[$]|eur|usd|gbp)?\s*\d[\d .,]*\s*(?:€|£|[$]|eur|usd|gbp)?[)]?)?$/i;
  return [button.innerText, button.getAttribute('aria-label'), button.alt,
          button.tagName === 'INPUT' && button.value].some(label => label &&
    final.test(label.normalize('NFD').replace(/[\u0300-\u036f]/g, '').replace(/\s+/g,' ').trim()));
};
const enterPayment = e => {
  if (finalPayment(e)) return true;
  if (!e?.form || e.tagName !== 'INPUT' || !['text','email','tel','search','url','password','number'].includes(e.type)) return false;
  return finalPayment([...e.form.elements].find(b => b.type === 'submit' || b.type === 'image'));
};
