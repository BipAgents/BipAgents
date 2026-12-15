expected => {
  const clean = s => s.normalize('NFD').replace(/\p{M}/gu,'').toLowerCase().replace(/[^\p{L}\d]+/gu,' ').trim();
  const heading = clean(document.title + ' ' + (document.querySelector('h1')?.innerText || ''));
  const position = name => (' '+heading+' ').indexOf(' '+clean(name)+' ');
  const [a,b] = expected.names.map(position);
  if (!heading || (a < 0 && b < 0)) return {state:'unknown'};
  if (a >= 0 && b >= 0 && a >= b) return {state:'wrong-route'};
  if (a < 0 || b < 0) return {state:'wrong-city', index:a < 0 ? 0 : 1};
  const date = new Date(expected.date+'T12:00:00Z');
  const [y,m,d] = expected.date.split('-');
  const forms = [d+' '+m+' '+y, y+' '+m+' '+d];
  for (const month of ['short','long']) {
    const name = clean(new Intl.DateTimeFormat(expected.locale,{month,timeZone:'UTC'}).format(date));
    for (const day of [d, String(+d)]) forms.push(day+' '+name, name+' '+day);
  }
  // An incomplete heading is not evidence of a different departure day.
  const months = Array.from({length:12}, (_,i) => new Date(Date.UTC(+y,i,1))).flatMap(value =>
    ['short','long'].map(month => clean(new Intl.DateTimeFormat(expected.locale,{month,timeZone:'UTC'}).format(value))));
  const hasDay = /\b\d{1,2} \d{1,2} 20\d\d\b|\b20\d\d \d{1,2} \d{1,2}\b/.test(heading) ||
    months.some(month => new RegExp('\\b(?:\\d{1,2} '+month+'|'+month+' \\d{1,2})\\b').test(heading));
  if (!hasDay) return {state:'unconfirmed'};
  if (!forms.some(s => (' '+heading+' ').includes(' '+s+' ')) ||
      (/\b20\d\d\b/.test(heading) && !heading.includes(y))) return {state:'wrong-day'};
  const text = clean(document.body.innerText);
  const number = text.match(/\b(\d+) (?:adultes?|adults?|passagers?|passengers?|voyageurs?)\b/) ||
      text.match(/\b(?:passagers?|passengers?|voyageurs?|adultes?|adults?)(?: velos)? (\d+)\b/);
  if (!number) return {state:'unconfirmed'};
  return {state:+number[1] === expected.adults ? 'ok' : 'wrong-count'};
}
