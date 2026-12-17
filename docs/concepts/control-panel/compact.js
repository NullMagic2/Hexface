// Keep the same settings and artwork as the full overview.
function createTabs(strip, catalog, onChange) {
  const pinned = ['Appearance', 'Wallpaper', 'Displays', 'Panel',
                  'Default Apps', 'Keyboard & Mouse', 'Power Manager', 'Session & Startup'];
  const names = ['Pinned', ...new Set(catalog.map(page => page[0]))];
  const tabs = names.map((name, i) => {
    const tab = document.createElement('button');
    tab.textContent = name;
    tab.id = 'category-' + i;
    tab.setAttribute('role', 'tab');
    tab.setAttribute('aria-controls', 'settings');
    tab.onclick = () => select(i);
    strip.append(tab);
    return tab;
  });
  let selected = 0;
  function select(index, notify = true) {
    selected = index;
    strip.style.setProperty('--index', index);
    tabs.forEach((tab, i) => {
      tab.setAttribute('aria-selected', i === index);
      tab.tabIndex = i === index ? 0 : -1;
    });
    if (notify) {
      onChange();
      tabs[index].focus({preventScroll: true});
      tabs[index].scrollIntoView({block: 'nearest', inline: 'nearest'});
    }
  }
  select(0, false);
  strip.onkeydown = event => {
    const last = tabs.length - 1;
    const index = {Home: 0, End: last, ArrowRight: (selected + 1) % tabs.length,
      ArrowLeft: (selected + last) % tabs.length}[event.key];
    if (index === undefined) return;
    event.preventDefault();
    select(index);
  };
  let delta = 0, time = 0;
  strip.addEventListener('wheel', event => {
    if (event.ctrlKey) return;
    event.preventDefault();
    const d = Math.abs(event.deltaY) > Math.abs(event.deltaX) ? event.deltaY : event.deltaX;
    if (event.timeStamp - time > 180 || delta * d < 0) delta = 0;
    time = event.timeStamp;
    delta += event.deltaMode === 0 ? d : Math.sign(d) * 100;
    if (Math.abs(delta) < 50) return;
    select(Math.max(0, Math.min(tabs.length - 1, selected + Math.sign(delta))));
    delta = 0;
  }, {passive: false});
  return {
    current: () => names[selected],
    items: () => selected ? catalog.filter(page => page[0] === names[selected])
                          : pinned.map(name => catalog.find(page => page[1] === name)),
    show(visible) {
      strip.hidden = !visible;
      content.setAttribute('role', visible ? 'tabpanel' : 'region');
      if (visible) {
        content.setAttribute('aria-labelledby', tabs[selected].id);
        content.removeAttribute('aria-label');
      } else {
        content.removeAttribute('aria-labelledby');
        content.setAttribute('aria-label', 'Settings');
      }
    }
  };
}
