// Compiled into the isolated suggestion picker. Match a locality before its region.
(want => {
  const fold = text => text.toLowerCase().normalize('NFD')
    .replace(/\p{M}/gu, '').replace(/đ/g, 'd').replace(/[\s\p{Pd}]/gu, '');
  const key = fold(want);
  return text => {
    if (!text) return 0;
    if (text === want) return 160;
    const label = fold(text);
    if (!key) return 0;
    if (label === key) return 150;
    if (fold(text.split(',', 1)[0]) === key) return 130;
    const extra = label.length - key.length;
    if (label.startsWith(key)) return 100 - Math.min(40, extra);
    if (label.includes(key)) return 65 - Math.min(35, extra);
    return 0;
  };
})
