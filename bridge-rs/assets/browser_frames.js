// The page inside the page a person sees and the agent's reading doesn't hold (a booking widget, a map): its title and
// address, never what follows `#` there. The largest three.
(scope => {
  const clean = s => (s || '').replace(/\s+/g,' ').trim();
  return [...scope.querySelectorAll('iframe,frame')].flatMap(e => {
    const {width, height} = e.getBoundingClientRect();
    if (width < 120 || height < 80 || e.closest('[inert],[aria-hidden=true]') ||
        !e.checkVisibility({opacityProperty:true,visibilityProperty:true})) return [];
    const at = /^https?:/.test(e.src) ? e.src.split('#')[0].slice(0,140) : '';
    let title = '';
    try { title = e.contentDocument?.title; } catch {}
    const words = [clean(e.title || e.getAttribute('aria-label') || title).slice(0,80), at].filter(Boolean);
    return words.length ? [{area:width*height, line:'Frame, content not shown here: '+words.join(' | ')}] : [];
  }).sort((a,b) => b.area-a.area).slice(0,3).map(f => f.line);
})
