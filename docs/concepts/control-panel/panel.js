// The prototype keeps sample preferences in memory only.
const $ = selector => document.querySelector(selector);
const pages = [
  ['Personal','Appearance', 'theme font style color', {'Accent color':['Berry','Violet','Ocean'], 'Font':['Ubuntu','Noto Sans','Lato']},
    '<path class="sun" d="M23 4a20 20 0 0 0 1 40c5 0 6-5 3-8s-1-8 4-8h5c13 0 9-24-13-24Z"/><circle cx="12" cy="24" r="3.4" class="rose"/><circle cx="17" cy="14" r="3.4" class="violet"/><circle cx="28" cy="12" r="3.4" class="sky"/><circle cx="36" cy="19" r="3.4" class="mint"/><circle cx="17" cy="34" r="3.5" fill="white" stroke="#d58a33"/><path class="glint" d="M7 19Q10 8 22 6.5"/>'],
  ['Personal','Default Apps','browser mime file associations',{'Web browser':['Firefox','Chromium'], 'File manager':['Thunar','Files']},
    '<rect x="5" y="5" width="16" height="16" rx="4" class="sky"/><rect x="27" y="5" width="16" height="16" rx="4" class="rose"/><rect x="5" y="27" width="16" height="16" rx="4" class="sun"/><rect x="27" y="27" width="16" height="16" rx="4" class="violet"/><path class="glint" d="M7.5 11Q7 7.5 11 7.5H15M30 11Q30 7.5 33 7.5H37M7.5 33Q7 29.5 11 29.5H15M30 33Q30 29.5 33 29.5H37"/>'],
  ['Personal','Accessibility','sticky slow bounce keys',{'Sticky keys':false,'Slow keys':false},
    '<circle class="sky" cx="24" cy="24" r="20"/><path class="glint" d="M8 17Q13 6 25 6.5"/><circle cx="24" cy="14" r="4" fill="white"/><path d="M12 19Q24 23 36 19M24 21v6m-6 9 6-10 6 10" fill="none" stroke="white" stroke-width="4"/>'],
  ['Personal','Screensaver','sleep inactivity password',{'Start after':['10 minutes','5 minutes','30 minutes','Never'],'Lock on activation':true},
    '<rect x="3" y="7" width="42" height="33" rx="6" class="violet"/><path class="glint" d="M5.5 14Q5.5 9.5 10 9.5H19"/><path class="sun" d="M24 13a11 11 0 1 0 10 15 12 12 0 0 1-10-15Z"/><path fill="white" d="M33 12q1 5 5 6-4 1-5 6-1-5-5-6 4-1 5-6"/>'],
  ['Desktop','Wallpaper','background desktop images verano',{'Wallpaper':['Ocaso','Brisa','Mango'], 'Show desktop icons':true},
    '<rect x="3" y="6" width="42" height="36" rx="5" class="sky"/><circle cx="33" cy="17" r="5" class="sun"/><path class="violet" d="M17 42 35 24l10 9v4a5 5 0 0 1-5 5Z"/><path class="mint" d="m3 31 11-12q2-2 4 0l21 23H8a5 5 0 0 1-5-5Z"/><path class="glint" d="M5.5 13Q5.5 8.5 10 8.5H22"/>'],
  ['Desktop','Panel','taskbar visibility position',{'Position':['Bottom','Top','Left','Right'],'Automatically hide panel':false},
    '<rect x="3" y="6" width="42" height="35" rx="5" class="slate"/><path class="glint" d="M5.5 13Q5.5 8.5 10 8.5H22"/><rect x="2" y="27" width="44" height="15" rx="4" class="violet"/><circle cx="10" cy="34.5" r="3" fill="white"/><path stroke="white" stroke-width="3" d="M18 34.5h.5m5.5 0h.5m10 0H39"/>'],
  ['Desktop','Workspaces','virtual desktops names',{'Number of workspaces':['3','1','2','4','6'], 'Wrap around edges':false},
    '<path d="M4 31 24 42 44 31" stroke="#56569b" stroke-width="5"/><path d="M4 30 24 41 44 30" stroke="#8a86ed" stroke-width="3"/><path class="sky" d="m3 23 21-11 21 11-21 12Z"/><path class="mint" d="M3 15 24 4l21 11-21 12Z"/><path class="glint" d="M10 14 24 6.8l4 2"/>'],
  ['Desktop','Panel Items','plugins launchers clock',{'Show clock':true,'Show workspace switcher':true},
    '<path class="rose" d="M6 10q0-3 3-3h9a5 5 0 1 1 10 0h9q3 0 3 3v9a5 5 0 1 1 0 10v10q0 3-3 3h-9a5.5 5.5 0 1 0-10 0H9q-3 0-3-3V29a5.5 5.5 0 1 0 0-10Z"/><path class="glint" d="M8.5 15v-3q0-2.5 2-2.5h9"/>'],
  ['Hardware','Displays','screen resolution scaling dpi rotation',{'Resolution':['3840 × 2160','2560 × 1440','1920 × 1080'], 'Scale':['200%','150%','125%','100%']},
    '<path class="slate" d="M19 31h10l1.5 9h4a2 2 0 0 1 0 4h-21a2 2 0 0 1 0-4h4Z"/><rect x="2" y="5" width="44" height="30" rx="4" class="slate"/><rect x="5" y="8" width="38" height="23" rx="2" class="sky"/><path class="glint" d="M8 17v-6h11"/><path d="M36 9 24 30h-6L30 9Z" fill="#ffffff40"/>'],
  ['Hardware','Keyboard & Mouse','layout keyway pointer input',{'Keyboard layout':['English (US)','Português (Brasil)','Deutsch'], 'Natural scrolling':false},
    '<rect x="2" y="9" width="44" height="30" rx="5" class="slate"/><path class="glint" d="M4.5 15Q4.5 11.5 9 11.5H21"/><path d="M8 18h32M8 25h32" stroke="white" stroke-width="3.5" stroke-dasharray=".5 5.8"/><path d="M14 32h20" stroke="white" stroke-width="3.5"/>'],
  ['Hardware','Color Profiles','slate icc calibration',{'Display profile':['sRGB','Display P3','Adobe RGB'], 'Use custom calibration':false},
    '<circle cx="24" cy="16" r="12" class="rose"/><circle cx="15" cy="31" r="12" class="mint"/><circle cx="33" cy="31" r="12" class="sky" opacity=".93"/><path class="glint" d="M15 13Q17 7 23 6.5M6 29Q8 22 15 21.5M24 29Q26 22 33 21.5"/>'],
  ['Hardware','Power Manager','battery brightness sleep',{'Power mode':['Balanced','Performance','Power Saver'], 'Dim screen when idle':true},
    '<rect x="39" y="18" width="7" height="12" rx="2" class="slate"/><rect x="2" y="11" width="40" height="26" rx="5" class="mint"/><path class="glint" d="M4.5 18Q4.5 13.5 9 13.5H15"/><path class="sun" d="M25 4 12 26h8l-2 17 14-22h-9Z"/>'],
  ['System','Session & Startup','restore login logout',{'Reopen apps at next login':true,'Show session chooser':false}, 'switch'],
  ['System','Autostart','login applications entries',{'Keyway':true,'Power Manager':true},
    '<circle cx="24" cy="24" r="20" class="sun"/><path class="glint" d="M8 17Q13 6 25 6.5"/><path d="M19 14q-2-1-2 2v16q0 3 2 2l15-9q2-1 0-2Z" stroke="#dd8338" fill="#fffdf4"/>'],
  ['System','Saved Sessions','save restore login',{'Default session':['Last session','Work','Home'], 'Show previews':true},
    '<path class="violet" d="M5 9q0-4 4-4h23l11 11v23q0 4-4 4H9q-4 0-4-4Z"/><path d="M14 5h17v12H14Z" fill="#dddcfe" stroke="#6748af"/><path d="M26 9v4" stroke="#6748af" stroke-width="4"/><rect x="12" y="24" width="24" height="19" rx="2" fill="white" stroke="#6748af"/><path stroke="#ad99d9" d="M17 30h14M17 36h9"/><path class="glint" d="M8 15V9h2"/>'],
  ['System','Running Apps','clients priority processes',{'Restart Thunar if closed':false,'Restart panel if closed':true},
    '<rect x="3" y="6" width="42" height="36" rx="5" class="sky"/><path class="glint" d="M5.5 13Q5.5 8.5 10 8.5H22"/><path stroke="white" stroke-width="3" d="M8 26h7l4-10 7 17 5-11 3 4h6"/>']
];
const search = $('input'), content = $('section'), panel = $('main');
const values = new Map();
let active = null;
const tabs = $('#categories') ? createTabs($('#categories'), pages, resetSearch) : null;
function button(text, icon, action, cls = '') {
  const el = document.createElement('button');
  el.className = cls;
  el.innerHTML = icon;
  el.append(text);
  el.onclick = action;
  return el;
}
function line(shapes) {
  return '<svg class="line" viewBox="0 0 24 24" aria-hidden="true">' + shapes + '</svg>';
}
function icon(shapes) {
  return shapes === 'switch'
    ? '<img class="icon" alt="" src="../../../apps/hexface/assets/session/switch.svg">'
    : '<svg class="icon" viewBox="0 0 48 48" aria-hidden="true">' + shapes + '</svg>';
}
function resetSearch() {
  active = null;
  search.value = '';
  render();
}
function setPreference(key, value) {
  values.set(key,value);
  if (key === 'Wallpaper') {
    document.documentElement.style.setProperty('--paper','url("../../../apps/hexface/assets/verano/'+value.toLowerCase()+'.png")');
  }
  if (key === 'Font') document.body.style.fontFamily = value;
  if (key === 'Accent color') document.documentElement.style.setProperty('--berry', {Berry:'#992f63',Violet:'#6243ad',Ocean:'#265fa3'}[value]);
}
function detail([,name,,fields,shape]) {
  const box = document.createElement('div');
  box.className = 'page';
  const heading = document.createElement('h3');
  heading.innerHTML = icon(shape);
  heading.append(name);
  box.append(heading);
  if (name === 'Wallpaper') {
    const preview = document.createElement('div');
    preview.className = 'thumbnail';
    box.append(preview);
  }
  for (const [key,options] of Object.entries(fields)) {
    const row = document.createElement('label');
    row.append(key);
    const select = Array.isArray(options);
    const control = document.createElement(select ? 'select' : 'input');
    if (select) {
      options.forEach(value => control.add(new Option(value,value)));
      control.value = values.get(key) ?? options[0];
    } else {
      control.type = 'checkbox';
      control.checked = values.get(key) ?? options;
    }
    control.onchange = () => setPreference(key, select ? control.value : control.checked);
    row.append(control);
    box.append(row);
  }
  return box;
}
function openPage(page) {
  active = page;
  render();
  content.focus();
}
function render() {
  const terms = search.value.toLowerCase().trim().split(/\s+/);
  if (tabs) tabs.show(!active && !search.value.trim());
  content.replaceChildren();
  content.scrollTop = 0;
  if (active) {
    const back = button(search.value ? 'Search results' : (tabs?.current() ?? 'All settings'),
      line('<path d="m15 5-7 7 7 7"/>'), () => openPage(null));
    back.id = 'back';
    content.append(back,detail(active));
    return;
  }
  if (tabs && !search.value.trim()) {
    const tiles = document.createElement('div');
    tiles.className = 'tiles';
    for (const page of tabs.items()) tiles.append(button(page[1],icon(page[4]),() => openPage(page),'tile'));
    content.append(tiles);
    return;
  }
  for (const category of new Set(pages.map(page => page[0]))) {
    const matches = pages.filter(([cat,name,tags,fields]) => cat === category && terms.every(term =>
      [cat,name,tags,...Object.keys(fields)].join(' ').toLowerCase().includes(term)));
    if (!matches.length) continue;
    const title = document.createElement('h2');
    title.textContent = category;
    const tiles = document.createElement('div');
    tiles.className = 'tiles';
    for (const page of matches) tiles.append(button(page[1],icon(page[4]),() => openPage(page),'tile'));
    content.append(title,tiles);
  }
  if (!content.children.length) content.textContent = 'No matching settings. Try “display” or “keyboard”.';
}
search.oninput = () => { active = null; render() };
$('#maximize').onclick = event => {
  const max = panel.classList.toggle('max');
  event.currentTarget.setAttribute('aria-label', max ? 'Restore size' : 'Maximize');
};
function toggle() {
  panel.hidden = !panel.hidden;
  $('#restore').hidden = !panel.hidden;
  if (panel.hidden) $('#restore').focus();
  else search.focus();
}
$('#minimize').onclick = $('#restore').onclick = toggle;
$('#close').onclick = () => { resetSearch(); toggle() };
document.addEventListener('keydown', event => {
  if (panel.hidden) return;
  if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'f') {
    event.preventDefault();
    search.focus();
    search.select();
  }
  if (event.key === 'Escape') {
    if (active) openPage(null);
    else resetSearch();
  }
  if (event.key === 'Enter' && document.activeElement === search) $('.tile')?.click();
});
render();
