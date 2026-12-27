// The control a gesture presses, its names, and what the second look reads of the page around it (second_look.rs). No
// word here says what a button does: the browsing model reads the page. Never a text field's value.
const buttons = 'button,[role=button],input[type=submit],input[type=button],input[type=image],a[href]';
const up = n => n.assignedSlot || n.parentElement || n.getRootNode().host;   // as drawn: slots, web components
const buttonOf = e => { while (e && !e.matches(buttons)) e = up(e); return e || null; };
const labelsOf = (button, generated = true) => {
  const labels = [button.innerText, button.getAttribute('aria-label'), button.getAttribute('title'), button.getAttribute('alt')];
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
    for (const e of button.querySelectorAll('slot')) labels.push(e.assignedNodes({flatten:true}).map(n => n.textContent).join(' '));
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
const plain = s => s.normalize('NFD').replace(/[\u0300-\u036f]/g, '').replace(/\s+/g, ' ').trim();
const line = s => s.replace(/\s+/g, ' ').trim().slice(0, 160);
// The last buttons of an order that no page uses for anything else: what stands when the model misses one, or can't answer.
const lastButton = /^(?:(?:(?:pay|payer|pagar|bezahlen|betalen)(?: (?:now|maintenant|ahora))?|(?:jetzt|nu) (?:bezahlen|betalen)|paga ora)(?:\W*(?:[a-z]{3}\W*)?\d[\d .,']*\W*(?:[a-z]{3})?)?|(?:place|submit|send) (?:your |my )?order|(?:jetzt )?(?:zahlungspflichtig|kostenpflichtig) bestellen|bestellung (?:aufgeben|abschicken|absenden)|commander avec obligation de paiement|(?:passer|confirmer) (?:la|ma) commande|(?:realizar|confirmar) (?:el )?pedido|conferma ordine|bestelling plaatsen)$/i;
const moneySign = String.raw`(?:\p{Sc}|zł|\b(?:eur|euros?|usd|gbp|chf|cad|aud|nzd|sgd|hkd|sek|nok|dkk|isk|pln|czk|kc|huf|ron|lei|bgn|rsd|jpy|yen|cny|rmb|krw|twd|thb|baht|vnd|idr|myr|php|inr|ils|aed|sar|qar|tl|mad|dhs?|dirhams?|tnd|dzd|egp|zar|xof|xaf|fcfa|brl|reais|mxn|ars|clp|pesos?|rub|uah|kr|dollars?|pounds?|francs?)\b)`;
const moneyNumber = String.raw`(?:\d{1,3}(?:[ .,'’]\d{3})+(?:[.,]\d{1,2})?|\d+(?:[.,]\d{1,2})?)(?!\d)`;
const amounts = text => [...text.matchAll(new RegExp(`(?:${moneySign} ?${moneyNumber}|${moneyNumber} ?${moneySign})`, 'giu'))].map(m => m[0]);
const shownHere = e => e.getClientRects().length && e.checkVisibility({visibilityProperty:true});
// All the person can read here, and where: open components and this site's own frames included, with `closed`, a root of its own.
const readAll = closed => {
  const roots = [], texts = [];
  const words = root => [...root.children].map(c => c.innerText || '').join('\n');
  const read = (from, text) => {
    roots.push(from); texts.push(text || '');
    for (const e of from.querySelectorAll('*')) if (e.shadowRoot) read(e.shadowRoot, words(e.shadowRoot));
    for (const e of from.querySelectorAll('iframe,frame')) {
      let inner = null;
      try { inner = shownHere(e) && e.contentDocument; } catch {}
      if (inner?.body) read(inner, inner.body.innerText);
    }
  };
  read(document, document.body?.innerText);
  if (closed && !roots.includes(closed)) read(closed, words(closed));
  return {roots, texts};
};
const reach = 'tel|phone|telephone|(?<!mail )address|(?<!mail[- ])adresse(?! (?:e-?mail|mail|electronique|de courriel))|postal-code|postcode|zip';
const isContact = e => shownHere(e) && !/^(?:checkbox|radio)$/.test(e.type) && new RegExp(`(?:^name\\b|\\b(?:given-name|family-name|first.?name|last.?name|prenom|nom|surname|e-?mail|${reach}))\\b`, 'i').test(
  plain([e.autocomplete,e.name,e.type,e.placeholder,e.getAttribute('aria-label'),e.labels?.[0]?.innerText].join(' ')));
// Whether this field is in a booking's own form: the person's details go there with no card (contact_sites.rs).
const books = /\b(?:(?:reserv|prenot|book(?!mark)|buch)\w*|rendez-vous|termin|cita|appointment|afspraak)\b/i;
const bookingForm = e => [...(e.form || e.getRootNode()).querySelectorAll('button,[role=button],input[type=submit]')]
  .some(b => labelsOf(b, false).some(s => books.test(plain(s))));
// A link to another page.
const opensPage = button => {
  const raw = (button.getAttribute('href') || '').trim();
  return button.matches('a[href]') && raw && !raw.startsWith('#') && /^https?:$/.test(button.protocol) &&
    button.href.split('#')[0] !== button.ownerDocument.URL.split('#')[0] && !button.hasAttribute('onclick');
};
// form.elements omits image inputs. The default submitter can be outside
// the form, and its formaction overrides the form's destination.
const defaultSubmitter = e => {
  if (!e?.form || e.tagName !== 'INPUT' || !['text','email','tel','search','url','password','number','date','month','week','time','datetime-local'].includes(e.type)) return null;
  return [...e.getRootNode().querySelectorAll('button,input[type=submit],input[type=image]')]
    .find(b => b.form === e.form && (b.type === 'submit' || b.type === 'image')) || null;
};
const isLast = e => { const b = buttonOf(e); return !!b && !opensPage(b) && labelsOf(b).some(s => lastButton.test(plain(s))); };
// What may act when `e` is pressed: null for a field, a choice, what opens or closes something, a link to another page, a
// search. A `div` counts where the pointer says it is pressed.
const actsOn = e => {
  let b = buttonOf(e) || buttonOf(sendControl(e));
  if (!b && !e.closest('input,select,textarea,label,summary,option')) for (let n = e; n && getComputedStyle(n).cursor === 'pointer'; n = up(n)) b = n;
  if (!b || opensPage(b) || b.closest('[role=search],search') || b.matches('[role=tab],[role=radio],[role=option],[role=switch],[role=checkbox],[aria-expanded],[aria-haspopup]') ||
    (b.type !== 'submit' && b.matches('[aria-pressed],[aria-checked],[aria-selected],[role=listbox] *,[role=grid] *,[role=menu] *,[role=radiogroup] *'))) return null;
  return /^(?:[+−–-]|\d{1,2})$/.test(line(b.innerText || b.value || '')) ? null : b;
};
const pressOf = e => isLast(e) ? buttonOf(e) : actsOn(e);
// What Enter or Space on `e` presses: its button, its form's, or the form alone.
const keyOn = (e, enter) => {
  const b = (enter && defaultSubmitter(e)) || buttonOf(e);
  if (enter && (e.type === 'search' || e.closest('[role=search],search'))) return isLast(b) ? b : null;
  return b ? pressOf(b) : enter && e.form && e.localName === 'input' ? e : null;
};
// The page for the second look, around the button `b` when it is here: the lines before and after it, the fields' names
// and whether each is filled. `speaks`: it names an amount, a means of paying, an hour or who the person is; else no question at all.
const around = b => {
  const {roots, texts} = readAll(b?.getRootNode()), all = selector => roots.flatMap(r => [...r.querySelectorAll(selector)]);
  const said = e => line(e?.innerText || e?.getAttribute?.('aria-label') || e?.title || e?.querySelector?.('img')?.alt || '');
  const label = b ? line(labelsOf(b)[0] || '') : '', first = line((b?.innerText || '').trim().split('\n')[0]) || label, lines = texts.map(t => t.split('\n').map(line).filter(Boolean)), flat = lines.flat();
  let at = flat.length;
  if (first) {
    // how many of its own words come before it in its part of the page
    const root = b.getRootNode(), own = roots.indexOf(root), range = b.ownerDocument.createRange();
    range.setStart(root.body || root, 0); range.setEndBefore(b);
    let left = range.toString().split(first).length - 1;
    const from = lines.slice(0, own).flat().length, found = lines[own].findIndex(l => l.includes(first) && left-- <= 0);
    if (found >= 0) at = from + found;
  }
  const step = all('[aria-current=step]').map(said).join(', '), typed = /^(?:text|email|tel|number|password|search|url|date|time|textarea)$/;
  const inputs = all('input,select,textarea,iframe,[role=radio],[role=checkbox],[aria-pressed]').filter(e => e.type !== 'hidden' && [e, ...e.labels || []].some(shownHere));
  const fields = inputs.slice(0, 30).map(e => {
    const name = (said(e.labels?.[0]) || e.placeholder || e.getAttribute('aria-label') || e.title || e.name || (typed.test(e.type) ? '' : said(e))).slice(0, 80);
    const tick = e.checked ?? (e.getAttribute('aria-checked') || e.getAttribute('aria-pressed'));
    const state = e.localName === 'iframe' ? 'frame' : e.localName === 'select' ? `chosen: ${said(e.selectedOptions[0]).slice(0, 60)}` :
      typed.test(e.type) ? (e.value ? 'filled' : 'empty') : [true,'true'].includes(tick) ? 'chosen' : 'not chosen';
    return `- ${name}: ${state}`;
  });
  const near = b ? [...flat.slice(Math.max(0, at - 45), at), '>>> [THIS BUTTON]', ...flat.slice(at + 1, at + 14)] : flat.slice(0, 60);
  const text = flat.join(' '), prices = [...new Set(amounts(text))];
  const twins = b ? all(b.matches(buttons) ? buttons : b.localName).filter(e => said(e) === said(b) && e.value === b.value) : [];
  return {label, rank:twins.indexOf(b), prices, doc:performance.timeOrigin, url:location.href, card:inputs.some(e => paymentField(e)),
    speaks:prices.length > 0 || /[*•·]{2,} ?\d{4}\b|\b(?:visa|mastercard|amex|paypal|klarna|iban|sepa)\b/i.test(text) || /\b(?:[01]?\d|2[0-3]) ?(?:[:h] ?[0-5]\d|h|uhr|uur|[ap]\.?m)\b/i.test(text) || inputs.some(e => paymentField(e) || isContact(e)),
    page:`Page: ${document.title} (${location.host}${location.pathname})${step && `\nCurrent step: ${step}`}\n${near.join('\n')}\nFields:\n${fields.join('\n') || '- none'}`};
};
