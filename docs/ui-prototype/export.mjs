import { spawn } from 'node:child_process';
import { mkdir, mkdtemp, readFile, realpath, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { basename, dirname, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { setTimeout as delay } from 'node:timers/promises';

const home = fileURLToPath(new URL('.', import.meta.url));
const browser = process.argv[2] ?? 'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe';
const temp = await realpath(tmpdir());
const profile = await mkdtemp(join(temp, 'ai-tool-ui-'));
const profilePath = await realpath(profile);
const child = spawn(browser, [
  '--headless=new', '--disable-gpu', '--no-first-run', '--no-default-browser-check',
  '--remote-debugging-port=0', `--user-data-dir=${profile}`, 'about:blank',
], { windowsHide: true, stdio: ['ignore','ignore','pipe'] });
let launchError;
let browserOutput = '';
child.on('error', (error) => { launchError = error; });
child.stderr.on('data', (data) => { browserOutput = (browserOutput + data).slice(-2000); });

async function retry(work, attempts = 65) {
  while (attempts--) {
    if (launchError) throw launchError;
    const result = await work().catch(() => null);
    if (result) return result;
    await delay(100);
  }
  throw new Error(`The headless browser or page did not become ready. ${browserOutput}`);
}

let socket;
try {
  const port = await retry(async () => (await readFile(join(profile, 'DevToolsActivePort'), 'utf8')).split(/\r?\n/)[0]);
  const pages = await retry(async () => await (await fetch(`http://127.0.0.1:${port}/json/list`)).json());
  socket = new WebSocket(pages.find(({type}) => type === 'page').webSocketDebuggerUrl);
  await new Promise((resolve, reject) => {
    socket.addEventListener('open', resolve, {once:true});
    socket.addEventListener('error', reject, {once:true});
  });
  let sequence = 0;
  const pending = new Map();
  socket.addEventListener('message', ({data}) => {
    const {id, result, error} = JSON.parse(data);
    const action = pending.get(id);
    if (!action) return;
    pending.delete(id);
    if (error) action.reject(new Error(error.message));
    else action.resolve(result);
  });
  const send = (method, params = {}) => new Promise((resolve, reject) => {
    const id = ++sequence;
    pending.set(id, {resolve, reject});
    socket.send(JSON.stringify({id, method, params}));
  });
  const evaluate = async (expression) => {
    const response = await send('Runtime.evaluate', {expression, returnByValue:true});
    if (response.exceptionDetails) throw new Error(response.exceptionDetails.text);
    return response.result.value;
  };
  await send('Page.enable');
  await send('Emulation.setDeviceMetricsOverride', {
    width: 1280, height: 800, deviceScaleFactor: 1.5, mobile: false,
  });
  await send('Emulation.setScrollbarsHidden', {hidden:true});
  const page = pathToFileURL(join(home,'index.html'));
  async function navigate(query) {
    const url = new URL(page);
    url.search = query;
    await send('Page.navigate', {url:url.href});
    await retry(() => evaluate(`location.search === ${JSON.stringify(url.search)} && document.readyState === 'complete' && !!document.querySelector('#stage').firstElementChild`));
    await send('Runtime.evaluate', {expression:'document.fonts.ready',awaitPromise:true});
    const svgControls = await evaluate(`(() => {
      return [...document.querySelectorAll('.icon-btn,button.send')].every(button=>
        button.getAttribute('aria-label') && button.querySelector('svg[aria-hidden=true]')) &&
        [...document.querySelectorAll('select')].every(select=>
          getComputedStyle(select).appearance==='base-select' &&
          getComputedStyle(select,'::picker(select)').borderTopLeftRadius==='10px' &&
          select.nextElementSibling?.matches('svg')) &&
        [...document.querySelectorAll('input[type=checkbox]')].every(check=>
          check.nextElementSibling?.matches('svg[aria-hidden=true]')) &&
        [...document.querySelectorAll('.mark')].every(mark=>mark.querySelector('svg'));
    })()`);
    if (!svgControls) throw new Error(`A control is missing its SVG icon: ${query}`);
  }
  async function openSelect(selector) {
    const expression = `document.querySelector(${JSON.stringify(selector)})`;
    await send('Runtime.evaluate', {expression:`${expression}.showPicker()`,userGesture:true});
    await retry(() => evaluate(`${expression}.matches(':open')`));
  }
  await navigate('screen=selection&export=1');
  await evaluate(`document.querySelector('[data-action=translate]').click()`);
  if (!await evaluate(`document.querySelector('.float .response').textContent.includes('先恢复原来的剪贴板')`)) throw new Error('Selection action did not open translation');
  await openSelect('.languages .select-wrap:last-child select');
  await send('Input.dispatchKeyEvent', {type:'rawKeyDown',key:'Escape',code:'Escape',windowsVirtualKeyCode:27});
  await send('Input.dispatchKeyEvent', {type:'keyUp',key:'Escape',code:'Escape',windowsVirtualKeyCode:27});
  await retry(() => evaluate(`!!document.querySelector('.float') && !document.querySelector('select:open')`));
  await evaluate(`document.querySelector('[data-action=pin]').click()`);
  if (!await evaluate(`document.querySelector('[data-action=pin]').getAttribute('aria-pressed')==='true'`)) throw new Error('Pin did not change state');
  await evaluate(`document.querySelector('.doc-body').click()`);
  if (!await evaluate(`!!document.querySelector('.float')`)) throw new Error('Clicking away closed the pinned panel');
  await evaluate(`document.querySelector('[data-action=continue]').click()`);
  if (!await evaluate(`document.querySelector('.conversation h1').textContent.includes('英译中')`)) throw new Error('Conversation transfer showed the wrong session');
  await evaluate(`document.querySelector('.composer textarea').value='测试追问'; document.querySelector('.composer').requestSubmit()`);
  await retry(() => evaluate(`document.querySelector('.feed').textContent.includes('原型演示回复')`));
  await evaluate(`document.body.dispatchEvent(new KeyboardEvent('keydown',{key:'F1',ctrlKey:true,bubbles:true}))`);
  if (!await evaluate(`!!document.querySelector('.float .composer')`)) throw new Error('Shortcut did not open quick chat');
  await evaluate(`document.body.dispatchEvent(new KeyboardEvent('keydown',{key:'Escape',bubbles:true}))`);
  if (await evaluate(`!!document.querySelector('.float')`)) throw new Error('Escape did not close quick chat');
  const screens = [
    ['chat',''], ['selection',''], ['translate',''], ['search',''], ['explain',''], ['quick',''],
    ['settings',''], ['settings','language'], ['settings','keys'], ['sync',''], ['tray',''],
  ];
  await mkdir(join(home, 'screens'), {recursive:true});
  for (const [screen, tab] of screens) {
    await navigate(`screen=${screen}&export=1${tab ? '&tab='+tab : ''}`);
    const window = await evaluate(`(() => {const r=document.querySelector('.window,.mock-desktop').getBoundingClientRect(); return [r.width,r.height,r.bottom,document.documentElement.scrollWidth];})()`);
    if (window[0] < 700 || window[1] < 450 || window[2] > 810 || window[3] > 1280) throw new Error(`Layout exceeds export bounds: ${screen}/${tab} ${window}`);
    if (tab==='language') await openSelect('.preferences .field:last-child select');
    const image = await send('Page.captureScreenshot', {format:'png',fromSurface:true});
    const name = tab || screen;
    await writeFile(join(home, 'screens', `${name}.png`), Buffer.from(image.data, 'base64'));
    console.log(`${name}.png`);
  }
  await navigate('sheet=1&export=1');
  await retry(() => evaluate(`(() => { const images=[...document.querySelectorAll('.gallery img')]; return images.length===11 && images.every(image => image.complete && image.naturalWidth===1920 && image.naturalHeight===1200); })()`));
  const {cssContentSize} = await send('Page.getLayoutMetrics');
  const overview = await send('Page.captureScreenshot', {
    format:'png', fromSurface:true, captureBeyondViewport:true,
    clip:{x:0,y:0,width:1280,height:Math.ceil(cssContentSize.height),scale:1},
  });
  await writeFile(join(home, 'screens', 'overview.png'), Buffer.from(overview.data, 'base64'));
  console.log('overview.png');
} finally {
  socket?.close();
  child.kill();
  if (dirname(profilePath) === temp && basename(profilePath).startsWith('ai-tool-ui-')) {
    await rm(profilePath, {recursive:true,force:true,maxRetries:3,retryDelay:180}).catch(() => {});
  }
}
