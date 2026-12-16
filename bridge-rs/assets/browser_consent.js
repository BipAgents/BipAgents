// One synchronous pass in the browser guard's isolated world. No listener survives a handover.
(() => {
  const initial = true;
  const managers = [
    '#onetrust-banner-sdk', '#onetrust-pc-sdk', '#didomi-host', '#usercentrics-root',
    '#CybotCookiebotDialog', '#truste-consent-track', '#truste-consent-content',
    '.qc-cmp2-container', '#qc-cmp2-ui', '#sd-cmp', '#sirdata-cmp', '#axeptio_overlay',
    '#cookie-banner', '#cookie-consent', '[data-testid="cookie-banner"]',
    '[data-testid="uc-default-wall"]', '[data-testid="uc-privacy-button"]'
  ].join(',');
  const decline = [
    '#onetrust-reject-all-handler', '.ot-pc-refuse-all-handler', '#didomi-notice-disagree-button',
    '[data-testid="uc-deny-all-button"]', '#CybotCookiebotDialogBodyButtonDecline',
    '#truste-consent-required', '.qc-cmp2-reject-all', '#sd-cmp-reject', '#axeptio_btn_dismiss',
    '[data-testid="cookie-banner-reject"]', '[data-qa="consent-refuse"]'
  ].join(',');
  const norm = s => (s || '').normalize('NFD').replace(/[\u0300-\u036f]/g, '')
    .toLowerCase().replace(/\s+/g,' ').replace(/[.!]+$/,'').trim();
  const negative = /^(?:refuser(?: tout| les cookies| les cookies facultatifs)?|tout refuser|continuer sans (?:accepter|consentir)|uniquement les (?:cookies )?(?:necessaires|essentiels)|(?:reject|decline|deny)(?: all)?(?: cookies)?|continue without accepting|(?:only (?:necessary|required|essential)|(?:necessary|essential) only)(?: cookies)?|alle ablehnen|ablehnen|nur notwendige|rechazar(?: todo| todas)?|rifiuta(?: tutto)?|alles weigeren)$/;
  const positive = /^(?:tout accepter|accepter tout|accept all|alle akzeptieren|aceptar todas)(?: cookies)?$/;
  const cookies = /\bcookies?\b|\btraceurs\b|tracking technologies|technologies de suivi/;
  const visible = el => {
    const rect = el.getBoundingClientRect();
    return rect.width && rect.height && rect.right > 0 && rect.bottom > 0 &&
      rect.left < innerWidth && rect.top < innerHeight &&
      el.checkVisibility({opacityProperty:true,visibilityProperty:true}) && !el.closest('[inert],[aria-hidden=true]');
  };
  const roots = [document], remote = [];
  let pending = false;
  for (const root of roots) {
    for (const e of root.querySelectorAll('*')) {
      if (e.shadowRoot && (roots.length < 48 || (roots.length < 64 && e.matches(managers)))) roots.push(e.shadowRoot);
      if (!e.shadowRoot && !e.childElementCount && e.id && e.matches(managers) && visible(e)) pending = true;
      if (e.tagName === 'IFRAME' && visible(e) && roots.length < 48) {
        try {
          if (e.contentDocument) roots.push(e.contentDocument);
          else if (/cookies?|consent|privacy|truste|trustarc|didomi|usercentrics|quantcast|axeptio|sirdata/i.test(
              [e.title,e.id,e.name,e.src].join(' ')) && e.src.startsWith('https://')) remote.push(e.src);
        } catch {}
      }
    }
    const panels = [...root.querySelectorAll(managers + ',dialog[open],[role=dialog],[aria-modal=true],[id*="cookie" i],[class*="cookie-banner" i]')];
    if (root.host?.matches(managers)) panels.push(root);
    // Custom banners without a role or a known manager. Only consider the closest container
    // pairing a cookie-specific choice with an explicit reference to cookies.
    for (const e of root.querySelectorAll('button,[role=button],input[type=button]')) {
      if (!negative.test(norm(e.innerText || e.value || e.getAttribute('aria-label'))) || !visible(e)) continue;
      for (let box=e.parentElement, n=0; box && box.tagName !== 'BODY' && n<5; box=box.parentElement,n++) {
        const words=norm(box.innerText);
        if (words.length > 2000) break;
        if (cookies.test(words) && /consent|tracking|traceurs|accepter|accept all|privacy/.test(words)) {
          panels.push(box);
          break;
        }
      }
    }
    for (const panel of panels) {
      const known = panel.matches?.(managers) || panel.host?.matches(managers);
      // innerText joins adjacent inline buttons to the preceding word on compact banners.
      const words = norm([...(panel.childNodes || [])].map(e => e.innerText ?? e.textContent).join(' '));
      if ((!known && !cookies.test(words)) || words.length > 12000) continue;
      const all = [...panel.querySelectorAll('button,[role=button],a,input[type=button],input[type=submit]')];
      const controls = all.filter(visible);
      if (!controls.length) continue;
      const label = e => norm(e.innerText || e.value || e.getAttribute('aria-label') || e.title);
      const safe = e => !e.disabled && !e.closest('[aria-disabled=true],label,[download],[formaction]') &&
        (!e.form || e.type === 'button') && !e.closest('a[href]:not([href="#"]):not([href=""])') &&
        !/payer|payment|pay now|acheter|conditions generales|terms and conditions/.test(label(e));
      const consent = known || /traceurs|consent|tracking|privacy|confidentialite|preferences|optional cookies|cookies (?:facultatifs|necessaires)/.test(words) ||
        controls.some(e => positive.test(label(e)) || /^(?:continuer sans accepter|tout refuser|reject all|necessary only)$/.test(label(e)));
      if (!consent) continue;
      const reject = controls.find(e => e.matches(decline) && !positive.test(label(e))) ||
        controls.find(e => negative.test(label(e)));
      // A privacy footer alone does not turn an offer into a cookie dialog.
      const heading = panel.querySelector('h1,h2,h3,[role=heading]');
      const topic = norm(panel.getAttribute?.('aria-label') || heading?.innerText || words);
      const cookieDialog = known || (cookies.test(topic) &&
        /^(?:cookies?\b|traceurs\b)|(?:utilis(?:ons|e)|gestion|parametres|preferences|consentement|accepter|choix|use|manage|settings|consent)\b.{0,42}\bcookies?\b|\bcookie (?:consent|settings|preferences)\b/.test(topic));
      const close = cookieDialog && controls.find(e => /^(fermer|non merci|close|dismiss|schliessen|cerrar|×)$/.test(label(e)));
      const modal = panel.matches?.('dialog:modal,[aria-modal=true]');
      // Never infer that consent is required from the wording alone.
      const blocked = modal && (panel.matches('dialog:modal') ||
        panel.contains(panel.ownerDocument.elementFromPoint(innerWidth / 2, innerHeight / 2)));
      const onlyAccept = initial && window === top && blocked && all.length === 1 && controls.length === 1 && positive.test(label(controls[0])) &&
        cookies.test(words) && !panel.querySelector('input:not([type=button]),select,textarea,[role=switch]') &&
        !/manage|preferences|parametrer|personnaliser|refuser|decline|reject|choices|mes choix|\b(?:conditions?|terms|cgu|cgv)\b/.test(words);
      const settings = controls.find(e => /^(?:parametrer|personnaliser|gerer mes choix|mes choix|manage preferences|cookie settings|manage cookies|more options)$/.test(label(e)));
      const target = reject || close || (onlyAccept && controls[0]) || (initial && settings && controls.some(e => positive.test(label(e))) && settings);
      // A manager id alone does not make an order action a consent choice.
      if (target && safe(target) && !/\b(?:ajouter|add|upgrade|bagages?|luggage|insurance|assurance|quantite|quantity|supplement)\b/.test(label(target))) {
        target.click();
        return target === settings ? 'settings' : 'handled';
      }
      if (modal || known || controls.some(e => positive.test(label(e)))) pending = true;
    }
  }
  if (remote.length) return remote.slice(0,4);
  return pending ? 'pending' : 'none';
})()
