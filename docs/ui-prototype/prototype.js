const paths = {
  plus: '<path d="M12 5v14M5 12h14"/>',
  find: '<circle cx="10.8" cy="10.8" r="5.6"/><path d="m15 15 4 4"/>',
  chat: '<path d="M19 14a3 3 0 0 1-3 3H9l-4 3V7a2 2 0 0 1 2-2h10a2 2 0 0 1 2 2z"/>',
  arrow: '<path d="M6 12h12m-5-5 5 5-5 5"/>',
  back: '<path d="M18 12H6m5 5-5-5 5-5"/>',
  up: '<path d="M12 18V6m-5 5 5-5 5 5"/>',
  stop: '<rect x="7" y="7" width="10" height="10" rx="1.5"/>',
  open: '<path d="M13 5h6v6m0-6-8 8m6 0v5a1 1 0 0 1-1 1H6a1 1 0 0 1-1-1V8a1 1 0 0 1 1-1h5"/>',
  copy: '<rect x="8" y="8" width="11" height="11" rx="2"/><path d="M15 8V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v7a2 2 0 0 0 2 2h2"/>',
  pin: '<path d="m15 3 6 6-2 2-2-1-4 4v3l-2 2-7-7 2-2h3l4-4-1-2zm-7 13-5 5"/>',
  close: '<path d="m6 6 12 12M18 6 6 18"/>',
  chevron: '<path d="m6 9 6 6 6-6"/>',
  min: '<path d="M6 12h12"/>',
  max: '<rect x="6" y="6" width="12" height="12" rx="1"/>',
  gear: '<circle cx="12" cy="12" r="3"/><path d="m10 4 4 0 .6 2 2 .9 2-.7 2 3.4-1.5 1.5v2l1.5 1.5-2 3.4-2-.7-2 .9-.6 2h-4l-.6-2-2-.9-2 .7-2-3.4 1.5-1.5v-2L3.4 9.6l2-3.4 2 .7 2-.9z"/>',
  clip: '<path d="m20 11-8 8a4.2 4.2 0 0 1-6-6l9-9a2.8 2.8 0 1 1 4 4l-9 9a1.4 1.4 0 0 1-2-2l8-8"/>',
  globe: '<circle cx="12" cy="12" r="8"/><path d="M4 12h16M12 4c3 2 3 14 0 16-3-2-3-14 0-16z"/>',
  language: '<path d="M3 6h11M8.5 3v3m3 0C11 11 7 14 4 15m2-6c1.3 2.5 3.1 4 5.6 5m.4 6 4-10 4 10m-6.5-3h5"/>',
  book: '<path d="M5 5h5a2 2 0 0 1 2 2v12a3 3 0 0 0-2-1H5zm14 0h-5a2 2 0 0 0-2 2v12a3 3 0 0 1 2-1h5z"/>',
  terminal: '<rect x="4" y="5" width="16" height="14" rx="2"/><path d="m8 9 3 3-3 3m4 0h4"/>',
  keyboard: '<rect x="3.5" y="6" width="17" height="12" rx="2"/><path d="M7 10h1m3 0h1m3 0h1m-8 4h8"/>',
  sync: '<path d="M19 10a7 7 0 0 0-12-4L4 9m0-4v4h4m-3 5a7 7 0 0 0 12 4l3-3m0 4v-4h-4"/>',
  check: '<path d="m5 12 4 4L19 6"/>',
  eye: '<path d="M2 12s3.5-6 10-6 10 6 10 6-3.5 6-10 6S2 12 2 12z"/><circle cx="12" cy="12" r="2.5"/>',
  folder: '<path d="M3 7a2 2 0 0 1 2-2h5l2 2h7a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/>',
  power: '<path d="M12 3v9M7 6a7 7 0 1 0 10 0"/>',
};
const icon = (name) => `<svg class="ico" viewBox="0 0 24 24" aria-hidden="true">${paths[name] || paths.chat}</svg>`;
const mark = '<span class="mark"><svg viewBox="0 0 24 24" aria-hidden="true"><path fill="currentColor" d="M12 0 15.6 8.16 24 12 15.6 15.6 12 24 8.16 15.6 0 12 8.16 8.16Z"/></svg></span>';
const select = (attributes, options) => `<span class="select-wrap"><select ${attributes}>${options}</select>${icon('chevron')}</span>`;
const checkbox = (checked = false, toggle = false) => `<span class="check-wrap${toggle ? ' switch-wrap' : ''}"><input type="checkbox"${toggle ? ' role="switch"' : ''}${checked ? ' checked' : ''}>${icon('check')}</span>`;
const tabs = [
  ['chat','完整窗口'],['selection','划词浮条'],['translate','翻译'],['search','搜索'],
  ['explain','解释'],['quick','快捷聊天'],['settings','设置'],['sync','同步冲突'],['tray','托盘'],
];
const gallery = [...tabs.slice(0, 7), ['language','语言和显示'], ['keys','快捷键'], ...tabs.slice(7)];
const valid = new Set(tabs.map(([key]) => key));
const params = new URLSearchParams(location.search);
let screen = valid.has(params.get('screen')) ? params.get('screen') : 'chat';
let setting = screen === 'sync' ? 'sync' : (params.get('tab') || 'model');
let from = 'default';
let hiddenWindow = false;
let composeText = '';
let files = [];
let pinned = new Set();
let threadDrafts = new Map();
let activeTimer;
let quickHotkey = 'Ctrl+F1';
const inputSource = 'Restore the original clipboard before showing results. The history cleanup runs in the background.';
const translated = '先恢复原来的剪贴板，再显示结果。剪贴板历史清理在后台进行。';
const noteSource = '为什么恢复剪贴板后，Win+V 里还有可能留下刚复制的文字？';
const urlHistory = 'https://support.microsoft.com/en-us/windows/apps/using-the-clipboard';
const urlDelete = 'https://learn.microsoft.com/en-us/uwp/api/windows.applicationmodel.datatransfer.clipboard.deleteitemfromhistory';
const headings = { default: 'Windows 剪贴板恢复', translate: '剪贴板说明 · 英译中', search: 'Windows 剪贴板历史', explain: 'Windows 剪贴板与历史', quick: '为什么本地划词也会慢？', new: '新建会话', markdown: 'Markdown 渲染边界' };
const answer = {
  default: '<h2>当前剪贴板和历史是两套状态</h2><p>当前剪贴板决定下一次粘贴的内容。Win+V 保存的是 Windows 捕获的历史条目，所以恢复当前内容后，历史中仍可能保留一次临时复制。</p><ul><li><b>复制前</b>保存可恢复的数据格式。</li><li><b>取词后</b>恢复原内容，尽快显示结果。</li><li><b>后台</b>按条目 ID 和原文匹配，删除本次产生的本机历史。</li></ul><p class="callout">恢复当前内容后就能显示结果，Win+V 清理会继续在后台完成。</p>',
  translate: `<p>${translated}</p>`,
  search: '<h2>Windows 提供单条历史删除接口</h2><p>本机可以按指定条目删除历史。剪贴板历史最多保存 25 条，旧条目可能在满额时被系统移除。</p>',
  explain: '<h2>“恢复”与“删除”各管一件事</h2><p>恢复当前剪贴板，把下一次粘贴的内容换回原来的文字。</p><p>删除 Win+V 历史，处理已经被系统另存的临时条目。两步分开后，浮条可以先显示。</p>',
  quick: '<p>主要是等外部应用和 Windows 返回选区。恢复完成后即可弹出浮条，历史清理可以继续在后台跑。</p>',
  markdown: '<h2>显示结构化内容</h2><p>有序列表、<b>加粗</b>和 <code>inline code</code> 使用统一的渲染样式。外部链接交给系统默认浏览器打开。</p>',
};
const question = {
  default: noteSource, translate: inputSource, search: 'Windows 的 Win+V 历史能删除单条吗？',
  explain: '恢复剪贴板和删除 Win+V 历史有什么区别？', quick: '为什么都是本地操作，划词也会等一秒？',
  markdown: 'Markdown 里的列表和代码要怎么显示？',
};
const $ = (value) => document.querySelector(value);
const esc = (value) => String(value).replace(/[&<>"']/g, (character) => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[character]));
const smallButton = (name, label, action, pressed) => `<button class="icon-btn" type="button" title="${label}" aria-label="${label}" data-action="${action}"${pressed === undefined ? '' : ` aria-pressed="${pressed}"`}>${icon(name)}</button>`;
const button = (label, action, name, style = 'subtle') => `<button type="button" class="btn ${style}" data-action="${action}">${name ? icon(name) : ''}${label}</button>`;
const labelIcon = (key) => ({translate:'language',search:'find',explain:'book',quick:'chat'}[key] || 'chat');
const sourceLinks = () => `<a class="source-link" href="${urlDelete}" target="_blank" rel="noopener">${icon('book')}<span>单条历史删除接口<small>Microsoft Learn</small></span>${icon('open')}</a>
  <a class="source-link" href="${urlHistory}" target="_blank" rel="noopener">${icon('globe')}<span>Windows 剪贴板使用说明<small>Microsoft 支持</small></span>${icon('open')}</a>`;

function chrome(title, floating = false) {
  return `<div class="titlebar"><div class="windowname">${mark}${title}</div><div class="controls">${floating
    ? smallButton('pin', '固定窗口', 'pin', pinned.has(screen)) + smallButton('open', '在完整窗口继续', 'continue')
    : smallButton('min', '最小化', 'hide') + smallButton('max', '切换窗口大小', 'maximize')
  }${smallButton('close','关闭窗口','hide')}</div></div>`;
}

function composer(compact = false) {
  return `<form class="composer" data-compose><div class="files">${files.map((name,index) =>
    `<button type="button" data-file="${index}" aria-label="移除 ${esc(name)}">${icon('clip')}${esc(name)}${icon('close')}</button>`).join('')}</div>
    <textarea name="message" aria-label="消息输入" placeholder="${compact ? '追问…' : '继续这个会话…'}">${esc(composeText)}</textarea>
    <div class="compose-actions"><div><label><input type="file" multiple hidden><button class="icon-btn" type="button" data-action="attach" title="添加附件" aria-label="添加附件">${icon('clip')}</button></label>
    <button type="button" class="btn subtle" aria-pressed="false" data-action="search-toggle">${icon('globe')}搜索</button></div>
    <button class="btn solid send" aria-label="发送" title="发送" type="submit">${icon('up')}</button></div></form>`;
}

function extras(key) {
  return (threadDrafts.get(key || 'default') || []).map(({input, output, progress}) =>
    `<div class="user-row"><div class="user-bubble">${esc(input)}</div></div><div class="assistant-row">${mark}<div class="response"><p>${esc(output)}${progress ? '<span class="stream"></span>' : ''}</p></div></div>`).join('');
}

function fullWindow() {
  const history = [
    ['default','Windows 剪贴板恢复','chat'],
    ['translate','剪贴板说明 · 英译中','language'],
    ['search','Windows 剪贴板历史','find'],
    ['explain','Windows 剪贴板与历史','book'],
    ['markdown','Markdown 渲染边界','terminal'],
    ['quick','为什么本地划词也会慢？','chat'],
  ];
  const rows = (items) => items.map(([key,title,i]) => `<button class="side-row" aria-current="${key===from}" data-history="${key}">${icon(i)}<span>${title}</span></button>`).join('');
  return `<article class="window">${chrome('AI Tool')}<div class="app-body">
  <aside class="sidebar"><div class="side-actions">${button('新建会话','new','plus','solid')}
  <label class="find">${icon('find')}<input id="find-history" placeholder="搜索会话" aria-label="搜索会话"></label></div>
  <p class="history-group">今天</p>${rows(history.slice(0,4))}
  <p class="history-group" style="margin-top:16px">更早</p>${rows(history.slice(4))}
  <div class="side-footer">${button('设置','settings','gear','subtle')}</div></aside>
  <section class="conversation"><div class="topline"><h1>${headings[from]}</h1>
    <label class="sub">模型 ${select('class="btn line-btn model" aria-label="模型"', '<option>DeepSeek Chat</option><option>自定义模型</option>')}</label></div>
  <div class="feed">${from==='new' ? '' : `<div class="user-row"><div class="user-bubble">${question[from]}</div></div><div class="assistant-row">${mark}<div class="response">${answer[from]}${from==='search'?sourceLinks():''}
  <div class="response-toolbar">${smallButton('copy','复制回复','copy')}</div></div></div>`}${extras(from)}</div>
  <div class="compose-shell">${composer()}<div class="compose-meta"><span>Enter 发送 · Shift + Enter 换行</span></div></div>
  </section></div></article>`;
}

function underlay(selected) {
  return `<article class="mock-doc"><header><span>${icon('book')}　原型开发笔记</span><span class="mock-controls">${icon('min')}${icon('max')}${icon('close')}</span></header><div class="doc-body">
    <div class="doc-label">桌面集成</div><h2>Clipboard and selection</h2>
    <p>When an application does not expose selected text, the selection tool may copy the text briefly and restore the previous clipboard content.</p>
    <p>${selected ? `<mark>${inputSource}</mark>` : inputSource}</p>
    <p>Measure native selection lookup, copy and restoration separately. Keep the selection toolbar responsive while Windows updates clipboard history.</p>
  </div></article>`;
}

function panel(key) {
  const title = {translate:'翻译',search:'搜索',explain:'解释',quick:'快捷聊天'}[key];
  const languages = `<div class="languages">
    ${select('aria-label="源语言"', '<option>自动检测 · 英文</option><option>中文</option><option>英文</option>')}
    ${icon('arrow')}
    ${select('aria-label="目标语言"', '<option>简体中文</option><option>英文</option><option>日语</option>')}
  </div>`;
  return `<article class="float ${key==='quick'?'quick':''}" aria-label="${title}">${chrome(title,true)}
  <div class="float-body">${key==='quick' ? `<div class="user-row"><div class="user-bubble">${question.quick}</div></div>` :
     `<details class="source-box" open><summary>${icon('chevron')}原文</summary>${question[key]}</details>`}
  ${key==='translate' ? languages : ''}
  <div class="response">${answer[key]}${key==='search'?sourceLinks():''}</div>${extras(key)}${composer(true)}</div>
  <footer class="float-footer"><span class="sub">${pinned.has(key) ? '已置顶 · Esc 或关闭按钮收起' : '未置顶 · 切走焦点即收起'}</span>
  ${button('在完整窗口继续','continue','open','soft')}</footer></article>`;
}

function desktop(key) {
  const toolbar = `<div class="selection-bar" aria-label="选区操作">${mark}${button('翻译','translate','language','soft')}
    ${button('搜索','search','find')}${button('解释','explain','book')}${smallButton('close','关闭浮条','hide')}</div>`;
  const tray = `<div class="tray"><div class="tray-head">${mark}AI Tool</div><button class="side-row" data-action="chat">${icon('open')} 打开完整窗口</button>
    <button class="side-row" data-action="quick">${icon('chat')} 快捷聊天 <kbd style="margin-left:auto;color:var(--muted)">${quickHotkey}</kbd></button>
    <button class="side-row" data-action="settings">${icon('gear')} 设置</button><button class="side-row tray-quit" data-action="hide">${icon('power')} 退出</button></div>`;
  return `<section class="mock-desktop ${key==='tray'?'tray-desktop':''}">${underlay(key==='selection'||key==='translate')}
    <div class="taskbar"><div class="task-icons">${icon('max')}${icon('find')}${icon('folder')}<button class="icon-btn" title="系统托盘" aria-label="系统托盘" data-action="tray">${mark}</button></div><div class="task-clock">14:08<br>2026-12-07</div></div>
    ${hiddenWindow ? '' : key==='selection' ? toolbar : key==='tray' ? tray : panel(key)}</section>`;
}

const field = (name, input, details = '') => `<label class="field"><div>${name}${details ? `<small>${details}</small>` : ''}</div><div>${input}</div></label>`;
const group = (heading, body) => `<section class="settings-section"><h2>${heading}</h2>${body}</section>`;
const value = (content, type = 'text') => `<input type="${type}" value="${esc(content)}">`;
const settingTabs = [['model','模型与搜索','gear'],['language','翻译','language'],['keys','快捷键与窗口','keyboard'],['sync','WebDAV 同步','sync']];
function preferences() {
  const probe = label => `<div class="probe-row">${button(label,'probe','sync','line-btn')}<span class="sub" role="status"></span></div>`;
  const sections = {
    model: group('模型供应商',
      field('API 端点', value('https://api.example.com/v1','url')) + field('API Key', '<div class="field-control"><input value="sample-key-only" type="password"><button class="btn line-btn" data-action="reveal" type="button">显示</button></div>') +
      field('模型', value('deepseek-chat')) +
      field('快捷功能禁用思考', checkbox(true,true), '用于快捷聊天、翻译、搜索和解释。完整窗口使用供应商默认设置。') +
      probe('检测模型连通性') + probe('检测多模态（图片）')) +
      group('联网搜索', field('Tavily API Key', value('sample-search-key','password')) + probe('检测搜索连通性')),
    language: group('默认翻译语言', field('源语言', select('', '<option>自动检测</option><option>中文</option><option>英文</option>')) +
      field('目标语言', select('', '<option>根据源语言自动选择</option><option>简体中文</option><option>英文</option>'),'中文默认译成英文，其余默认译成中文。')),
    keys: group('全局快捷键', field('快捷聊天', `<input data-hotkey value="${quickHotkey}" readonly>`, '点击框后按下组合键。')) +
      group('浮窗', field('恢复最近会话', '<input type="number" min="0" step="1" value="3">', '单位分钟，0 表示关闭自动恢复。')),
    sync: group('服务器',
      field('WebDAV 地址', value('https://dav.example.com/ai-tool/','url')) +
      field('用户名', value('desktop')) + field('WebDAV 密码', value('example-password','password')) +
      field('自动同步', checkbox(true))) + '<p class="notice">同步配置包含模型 API Key。使用受信任的 WebDAV 服务。</p>' +
      group('快捷键冲突', '<p class="field">本机保留现有快捷键，选择后再更新配置。</p><div class="conflict-choices"><label><input type="radio" name="conflict" checked> 本机 · Ctrl+F3</label><label><input type="radio" name="conflict"> 远端 · Ctrl+F2</label></div>'),
  };
  const title = settingTabs.find(([key])=>key===setting)?.[1] || '模型与搜索';
  return `<article class="window">${chrome('AI Tool · 设置')}<div class="settings-grid"><nav class="settings-nav" aria-label="设置类别">
    <button class="side-row back" data-action="chat">${icon('back')} 返回会话</button>${settingTabs.map(([key,label,i])=>
      `<button class="side-row" aria-current="${key===setting}" data-setting="${key}">${icon(i)}${label}</button>`).join('')}</nav>
    <section class="preferences"><h1>${title}</h1>${sections[setting] || sections.model}<footer class="prefs-footer"><span id="settings-status" class="sub" role="status"></span>
      ${button(setting==='sync'?'应用所选值':'保存设置','save',null,'solid')}</footer></section></div></article>`;
}

function update() {
  if (params.has('export')) document.body.classList.add('export');
  $('#screens').innerHTML = tabs.map(([key,label]) => `<a href="?screen=${key}" data-go="${key}" aria-current="${key===screen?'page':'false'}">${label}</a>`).join('');
  if (params.has('sheet')) {
    $('#stage').innerHTML = `<section class="gallery"><h1>AI Tool · 界面图集</h1><div class="gallery-grid">${gallery.map(([key,label]) =>
      `<figure><a href="screens/${key}.png"><img src="screens/${key}.png" width="540" height="338" alt="${label}"><figcaption>${label} ${icon('open')}</figcaption></a></figure>`).join('')}</div></section>`;
    return;
  }
  $('#stage').innerHTML = hiddenWindow && ['chat','settings','sync'].includes(screen) ? desktop('tray') :
    screen==='chat' ? fullWindow() : screen==='settings'||screen==='sync' ? preferences() : desktop(screen);
}

function go(next) {
  screen=next; hiddenWindow=false; composeText=''; files=[];
  if (next==='settings') setting='model';
  if (next==='sync') setting='sync';
  if (!params.has('export')) history.replaceState(null,'',`?screen=${screen}`);
  update();
}

document.addEventListener('click', (event) => {
  const nav = event.target.closest('[data-go]');
  if (nav && !params.has('sheet')) { event.preventDefault(); go(nav.dataset.go); return; }
  const item = event.target.closest('[data-history], [data-setting], [data-action], [data-file]');
  if (!item) {
    if (event.target.closest('.mock-desktop') && !event.target.closest('.float,.selection-bar,.tray,.taskbar')
       && ['translate','search','explain','quick'].includes(screen) && !pinned.has(screen)) {
      hiddenWindow=true; update();
    }
    return;
  }
  if ('file' in item.dataset) { files.splice(Number(item.dataset.file),1); update(); return; }
  if (item.dataset.history) { from=item.dataset.history; composeText=''; update(); return; }
  if (item.dataset.setting) { setting=item.dataset.setting; update(); return; }
  const action=item.dataset.action;
  if (valid.has(action)) { go(action); return; }
  switch (action) {
    case 'new': from='new'; composeText=''; files=[]; update(); $('.composer textarea').focus(); break;
    case 'continue': from=screen; go('chat'); break;
    case 'hide': hiddenWindow=true; update(); break;
    case 'pin': if (pinned.has(screen)) pinned.delete(screen); else pinned.add(screen); update(); break;
    case 'attach': item.closest('label').querySelector('input').click(); break;
    case 'search-toggle': item.setAttribute('aria-pressed',item.getAttribute('aria-pressed')!=='true'); item.classList.toggle('soft'); break;
    case 'copy': {
      const text=item.closest('.response').querySelector('p')?.textContent;
      if (text && navigator.clipboard) navigator.clipboard.writeText(text).then(
        () => { $('#announce').textContent='已复制'; item.innerHTML=icon('check'); },
        () => { $('#announce').textContent='浏览器未允许复制'; });
      break;
    }
    case 'maximize': $('.window')?.classList.toggle('wide'); break;
    case 'reveal': { const input=item.previousElementSibling; input.type=input.type==='password'?'text':'password'; item.textContent=input.type==='password'?'显示':'隐藏'; break; }
    case 'probe': item.closest('.probe-row').querySelector('[role=status]').textContent='原型演示，未连接服务'; break;
    case 'save': $('#settings-status').textContent='已在当前演示中应用'; break;
  }
});

document.addEventListener('input', ({target}) => {
  if (target.matches('.composer textarea')) composeText=target.value;
  if (target.id==='find-history') {
    const filter=target.value.trim().toLocaleLowerCase();
    document.querySelectorAll('[data-history]').forEach((node) => { node.hidden=!node.textContent.toLocaleLowerCase().includes(filter); });
  }
});
document.addEventListener('change', ({target}) => {
  if (target.matches('.composer input[type=file]')) {
    files.push(...Array.from(target.files, entry=>entry.name));
    update();
  }
});
document.addEventListener('keydown',(event) => {
  if (event.key==='Escape' && document.querySelector('.select-wrap > select:is(:open)')) return;
  const key=/^[a-z0-9]$|^F(?:[1-9]|10|11)$/i.test(event.key)?event.key.toUpperCase():
    /^Digit[0-9]$/.test(event.code)?event.code.slice(-1):'';
  const combination=key&&(event.ctrlKey||event.altKey)&&!event.metaKey&&!event.getModifierState('AltGraph')?
    [event.ctrlKey&&'Ctrl',event.altKey&&'Alt',event.shiftKey&&'Shift',key].filter(Boolean).join('+'):'';
  if (event.target.matches('[data-hotkey]') && event.key!=='Tab') {
    event.preventDefault();
    if (combination) {
      event.target.value=quickHotkey=combination;
      $('#settings-status').textContent='快捷键已在演示中生效';
    }
    if (combination || event.key==='Escape') event.target.blur();
    return;
  }
  if (event.key==='Escape' && !['chat','settings','sync'].includes(screen)) { hiddenWindow=true; update(); }
  if (combination===quickHotkey) { event.preventDefault(); go('quick'); $('.composer textarea')?.focus(); }
  if (event.key==='Enter' && !event.shiftKey && event.target.matches('.composer textarea')) { event.preventDefault(); event.target.form.requestSubmit(); }
});
document.addEventListener('submit',(event) => {
  if (!event.target.matches('[data-compose]')) return;
  event.preventDefault();
  const input=event.target.elements.message.value.trim();
  if (!input && !files.length) return;
  if (activeTimer) { clearInterval(activeTimer.timer); activeTimer.entry.progress=false; }
  const key=screen==='chat'?from:screen;
  const entry={input:[input,...files].filter(Boolean).join('\n'),output:'',progress:true};
  const entries=threadDrafts.get(key) || [];
  entries.push(entry);
  threadDrafts.set(key,entries);
  composeText=''; files=[]; update();
  const sample='原型演示回复。小窗与完整窗口显示同一会话，切换时会继续显示已经到达的文字。';
  const timer=setInterval(() => {
    entry.output=sample.slice(0,entry.output.length+4);
    if ((screen==='chat' && from===key) || screen===key) {
      const paragraphs=document.querySelectorAll('.assistant-row:last-of-type .response p');
      const last=paragraphs[paragraphs.length-1];
      if (last) last.innerHTML=esc(entry.output)+'<span class="stream"></span>';
    }
    if (entry.output===sample) { clearInterval(timer); entry.progress=false; activeTimer=null; document.querySelector('.stream')?.remove(); }
  },65);
  activeTimer={timer,entry};
});
update();
