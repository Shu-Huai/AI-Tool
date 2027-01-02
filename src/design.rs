//! 桌面界面的页面生成。
//!
//! 页面沿用早期界面原型的类名与视觉令牌（见 `assets/ui.css`）：完整窗口、小窗、设置三套外壳。
//! 这一层是纯函数，
//! 结构和文案能在普通单测里钉住；窗口、IPC、WebView 由各自模块负责。

use crate::render::escape;
use crate::settings::{ModelRef, Provider, Settings};
use crate::vault::ToolPermission;
use serde::Serialize;

/// 界面样式表。编译期嵌进二进制，运行时不依赖仓库目录。
pub const CSS: &str = include_str!("../assets/ui.css");
const SELECT_CSS: &str = include_str!("../assets/select.css");

/// 小窗的初始逻辑尺寸：原型里浮窗宽 468。
pub const PANEL_SIZE: (i32, i32) = (468, 600);

/// 划词工具条的逻辑尺寸：原型浮条高 48，量出来约 296 宽。
pub const BAR_SIZE: (i32, i32) = (274, 38);

const ICONS: &[(&str, &str)] = &[
    ("plus", r#"<path d="M12 5v14M5 12h14"/>"#),
    ("find", r#"<circle cx="10.8" cy="10.8" r="5.6"/><path d="m15 15 4 4"/>"#),
    ("arrow", r#"<path d="M6 12h12m-5-5 5 5-5 5"/>"#),
    ("back", r#"<path d="M18 12H6m5 5-5-5 5-5"/>"#),
    ("up", r#"<path d="M12 18V6m-5 5 5-5 5 5"/>"#),
    ("stop", r#"<rect x="7" y="7" width="10" height="10" rx="1.5"/>"#),
    ("copy", r#"<rect x="8" y="8" width="11" height="11" rx="2"/><path d="M15 8V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v7a2 2 0 0 0 2 2h2"/>"#),
    ("pin", r#"<path d="m15 3 6 6-2 2-2-1-4 4v3l-2 2-7-7 2-2h3l4-4-1-2zm-7 13-5 5"/>"#),
    ("close", r#"<path d="m6 6 12 12M18 6 6 18"/>"#),
    ("trash", r#"<path d="M4 7h16m-11 0V4h6v3m3 0-.8 12a1 1 0 0 1-1 1H7.8a1 1 0 0 1-1-1L6 7m4 4v5m4-5v5"/>"#),
    ("chevron", r#"<path d="m6 9 6 6 6-6"/>"#),
    ("min", r#"<path d="M6 12h12"/>"#),
    ("max", r#"<rect x="6" y="6" width="12" height="12" rx="1"/>"#),
    ("clip", r#"<path d="m20 11-8 8a4.2 4.2 0 0 1-6-6l9-9a2.8 2.8 0 1 1 4 4l-9 9a1.4 1.4 0 0 1-2-2l8-8"/>"#),
    ("globe", r#"<circle cx="12" cy="12" r="8"/><path d="M4 12h16M12 4c3 2 3 14 0 16-3-2-3-14 0-16z"/>"#),
    ("language", r#"<path d="M3 6h11M8.5 3v3m3 0C11 11 7 14 4 15m2-6c1.3 2.5 3.1 4 5.6 5m.4 6 4-10 4 10m-6.5-3h5"/>"#),
    ("book", r#"<path d="M5 5h5a2 2 0 0 1 2 2v12a3 3 0 0 0-2-1H5zm14 0h-5a2 2 0 0 0-2 2v12a3 3 0 0 1 2-1h5z"/>"#),
    ("bulb", r#"<path d="M15 14c.2-1 .7-1.7 1.5-2.5 1-.9 1.5-2.2 1.5-3.5A6 6 0 0 0 6 8c0 1 .2 2.2 1.5 3.5.7.7 1.3 1.5 1.5 2.5"/><path d="M9 18h6"/><path d="M10 22h4"/>"#),
    ("terminal", r#"<rect x="4" y="5" width="16" height="14" rx="2"/><path d="m8 9 3 3-3 3m4 0h4"/>"#),
    ("keyboard", r#"<rect x="3.5" y="6" width="17" height="12" rx="2"/><path d="M7 10h1m3 0h1m3 0h1m-8 4h8"/>"#),
    ("sync", r#"<path d="M19 10a7 7 0 0 0-12-4L4 9m0-4v4h4m-3 5a7 7 0 0 0 12 4l3-3m0 4v-4h-4"/>"#),
    ("download", r#"<path d="M12 4v11m-4-4 4 4 4-4M5 16v3a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-3"/>"#),
    ("check", r#"<path d="m5 12 4 4L19 6"/>"#),
  ("eye", r#"<path d="M2 12s3.5-6 10-6 10 6 10 6-3.5 6-10 6S2 12 2 12z"/><circle cx="12" cy="12" r="2.5"/>"#),
  ("appearance", r#"<circle cx="12" cy="12" r="8"/><path d="M12 4a8 8 0 0 0 0 16z" fill="currentColor" stroke="none"/>"#),
  ("folder", r#"<path d="M3 7a2 2 0 0 1 2-2h5l2 2h7a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/>"#),
];

// The tray renders this small SVG subset into its native menu DC. WebViews use the
// exact same symbols inline, so both surfaces get the same glyphs.
pub(crate) fn tray_icon(name: &str) -> Option<&'static str> {
    let (_, symbol) = include_str!("../assets/tray-icons.svg").split_once(&format!(r#"<symbol id="{name}""#))?;
    let (_, body) = symbol.split_once('>')?;
    Some(body.split_once("</symbol>")?.0.trim())
}

/// 一枚线性图标。名字不认识时退回对话图标，不往页面里塞空标签。
pub fn icon(name: &str) -> String {
    let body = ICONS
        .iter()
        .find(|(key, _)| *key == name)
        .map(|(_, body)| *body)
        .or_else(|| tray_icon(name))
        .unwrap_or_else(|| tray_icon("chat").expect("missing chat symbol"));
    format!(
        r#"<svg class="ico" viewBox="0 0 24 24" aria-hidden="true">{body}</svg>"#
    )
}

/// 产品标记：蓝色圆角方块里一颗星。
pub fn mark() -> &'static str {
    r#"<span class="mark" aria-hidden="true"><svg viewBox="0 0 24 24"><path fill="currentColor" d="M12 0 15.6 8.16 24 12 15.6 15.6 12 24 8.16 15.6 0 12 8.16 8.16Z"/></svg></span>"#
}

fn select(attributes: &str, options: &str) -> String {
    format!(r#"<span class="select-wrap"><select {attributes}>{options}</select>{}</span>"#, icon("chevron"))
}

fn checkbox(id: &str) -> String {
    format!(r#"<span class="check-wrap"><input id="{id}" type="checkbox">{}</span>"#, icon("check"))
}

/// 给一段已经拼好的页面套上文档外壳。
pub fn shell(inner: &str, script: &str) -> String {
    format!(
        "<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <style>{CSS}\n{SELECT_CSS}</style></head><body>{inner}<script>{COMMON_SCRIPT}\n{script}</script></body></html>"
    )
}

/// 完整窗口模型下拉中的一项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModelOption {
    pub provider_id: String,
    pub provider_name: String,
    pub model_id: String,
    pub label: String,
}

/// 发送回后端的模型选择；与 `settings::ModelRef` 形状一致，但只用于页面载荷。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModelChoice {
    pub provider_id: String,
    pub model_id: String,
}

/// 完整窗口模型下拉的初始状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModelState {
    pub models: Vec<ModelOption>,
    pub selected: Option<ModelChoice>,
    pub pinned: bool,
    pub fallback: bool,
    pub hint: String,
}

fn model_choice(reference: &ModelRef) -> ModelChoice {
    ModelChoice {
        provider_id: reference.provider_id.clone(),
        model_id: reference.model_id.clone(),
    }
}

fn provider_host(endpoint: &str) -> String {
    reqwest::Url::parse(endpoint.trim())
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .unwrap_or_else(|| "未知主机".to_owned())
}

/// 计算完整窗口模型下拉的状态：全部供应商/模型按配置顺序列出，选中项按会话 pin 或默认模型解析。
pub fn model_state(settings: &Settings, selection: Option<&ModelRef>) -> ModelState {
    let mut models = Vec::new();
    for provider in &settings.providers {
        let name = if provider.name.trim().is_empty() {
            "未命名供应商".to_owned()
        } else {
            provider.name.trim().to_owned()
        };
        let duplicate = settings
            .providers
            .iter()
            .filter(|other| other.name.trim() == name)
            .count()
            > 1;
        let host = provider_host(&provider.endpoint);
        for model in &provider.models {
            let label = if duplicate {
                format!("{name}（{host}） · {}", model.id)
            } else {
                format!("{name} · {}", model.id)
            };
            models.push(ModelOption {
                provider_id: provider.id.clone(),
                provider_name: name.clone(),
                model_id: model.id.clone(),
                label,
            });
        }
    }
    let pin_exists = selection.is_some_and(|reference| settings.contains_model(reference));
    let default_valid = settings
        .default_model
        .as_ref()
        .is_some_and(|reference| settings.contains_model(reference));
    let fallback = selection.is_some() && !pin_exists;
    let selected_ref = if pin_exists {
        selection
    } else if default_valid {
        settings.default_model.as_ref()
    } else {
        None
    };
    let selected = selected_ref.map(model_choice);
    let hint = if fallback && selected.is_some() {
        "本会话所选模型已被删除，当前使用默认模型。".to_owned()
    } else if fallback {
        "本会话所选模型已被删除，当前没有可用的默认模型。".to_owned()
    } else if selected.is_none() {
        "还没有可用的默认模型，请到设置里配置。".to_owned()
    } else {
        String::new()
    };
    ModelState {
        models,
        selected,
        pinned: pin_exists,
        fallback,
        hint,
    }
}

/// 把 `ModelState` 序列成可嵌进内联 `<script type="application/json">` 的文本。
pub fn model_state_json(settings: &Settings, selection: Option<&ModelRef>) -> String {
    let json = serde_json::to_string(&model_state(settings, selection)).unwrap_or_else(|_| "{}".to_owned());
    json.replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
}

/// 完整窗口的数据。
pub struct ChatPage<'a> {
    /// 顶栏右侧模型下拉的初始状态（已转义的 JSON）。
    pub model_state: &'a str,
    /// 左栏历史列表（已按「今天 / 更早」分组、已转义）。
    pub history: &'a str,
    /// 会话标题。
    pub title: &'a str,
    /// 右栏对话正文（已渲染的 HTML）。
    pub conversation: &'a str,
    /// 输入框下方的提示；为空则不占位。
    pub hint: &'a str,
}

/// 完整窗口：左栏历史、右栏对话与输入框。
pub fn chat_page(page: &ChatPage<'_>) -> String {
    chat_page_with_state(page, true, ToolPermission::Auto)
}

/// 完整窗口的思考按钮初始状态由会话决定（新会话默认开启）。旧调用方按自动审批展示。
#[cfg(test)]
pub fn chat_page_with_thinking(page: &ChatPage<'_>, thinking: bool) -> String {
    chat_page_with_state(page, thinking, ToolPermission::Auto)
}

/// 完整窗口的思考按钮与审批方式初始状态由会话决定。
pub fn chat_page_with_state(page: &ChatPage<'_>, thinking: bool, permission: ToolPermission) -> String {
    let hint = if page.hint.is_empty() {
        r#"<span id="hint" hidden></span>"#.to_owned()
    } else {
        format!(r#"<span id="hint">{}</span>"#, escape(page.hint))
    };
    let inner = format!(
        r#"<article class="app"><div class="app-body">
  <aside class="sidebar">
    <div class="side-actions">{new}{find}</div>
    <div class="history-scroll"><div id="history">{history}</div><p id="history-empty" class="side-empty" hidden>没有找到匹配的会话。</p><p id="history-more" class="side-empty" hidden>没有更多了</p><div id="history-sentinel" aria-hidden="true"></div></div>
    <div class="side-footer">
      <button class="side-row" data-action="settings" type="button">{gear}<span>设置</span></button>
    </div>
  </aside>
  <div class="side-resizer" id="side-resizer" role="separator" aria-orientation="vertical" aria-label="调整对话历史宽度" aria-controls="history" aria-valuemin="180" aria-valuemax="520" aria-valuenow="248" tabindex="0" title="拖动调整对话历史宽度，双击恢复默认"></div>
  <section class="conversation">
    <div class="topline">
      <div class="conversation-name"><h1 id="title">{title}</h1></div>
      <div class="conversation-actions"><span class="select-wrap model-wrap"><select class="model-select" id="model-select" aria-label="本会话模型" title="切换本会话使用的模型（下一轮生效）"></select>{model_chevron}</span>
        <button type="button" class="icon-btn delete-action" data-action="confirm-delete" aria-label="删除会话" title="删除会话" hidden>{trash}</button>
      </div>
    </div>
    <div class="feed" id="feed"><div class="transcript" id="content">{conversation}</div></div>
    <div class="compose-shell">
      {composer}
      <div class="compose-meta"><span>Enter 发送 · Shift + Enter 换行</span>{hint}</div>
    </div>
  </section>
</div>
<dialog class="confirm-dialog" id="delete-dialog" aria-labelledby="delete-title" aria-describedby="delete-detail">
  <form method="dialog">
    <h2 id="delete-title">删除会话？</h2>
    <p id="delete-detail">会话内容将从本机移除。已同步的会话会在 WebDAV 同步时从远端和其他设备移除。</p>
    <div class="confirm-actions">
      <button class="btn line-btn" type="submit" value="cancel" autofocus>取消</button>
      <button class="btn destructive" type="submit" value="delete">删除会话</button>
    </div>
  </form>
</dialog>
<script type="application/json" id="model-initial">{model_state}</script>
</article>"#,
        new = button("新建会话", "new", Some("plus"), "soft"),
        find = format!(
            r#"<label class="find">{icon}<input id="find-history" placeholder="搜索会话" aria-label="搜索会话"></label>"#,
            icon = icon("find")
        ),
        gear = icon("gear"),
        trash = icon("trash"),
        composer = composer("消息输入", "", thinking, permission),
        title = escape(page.title),
        model_state = page.model_state,
        model_chevron = icon("chevron"),
        history = page.history,
        conversation = page.conversation,
    );
    shell(&inner, CHAT_SCRIPT)
}

fn thinking_button(on: bool) -> String {
    format!(
        r#"<button class="btn line-btn thinking-btn" type="button" data-action="thinking" aria-pressed="{pressed}" title="{title}" aria-label="{label}"><span>思考</span></button>"#,
        pressed = if on { "true" } else { "false" },
        title = if on { "已开启思考：下一轮会请求并展示思考过程" } else { "已关闭思考：下一轮不请求思考过程" },
        label = if on { "思考已开启" } else { "思考已关闭" },
    )
}

pub fn welcome() -> String {
    r#"<h2 class="welcome">想聊点什么？</h2>"#.to_owned()
}

fn composer(label: &str, hint: &str, thinking: bool, permission: ToolPermission) -> String {
    let placeholder = if hint.is_empty() {
        String::new()
    } else {
        format!(" placeholder=\"{}\"", escape(hint))
    };
    format!(
        r#"<form class="composer" id="composer">
  <div id="attachment-chips" class="attachment-list" aria-label="待发送附件" hidden></div>
  <template id="remove-attachment-icon">{close}</template>
  <textarea id="draft" aria-label="{label}"{placeholder} rows="1"></textarea>
  <div class="compose-actions"><div>
    <button class="icon-btn" type="button" id="pick-attachments" title="添加附件" aria-label="添加附件">{clip}</button>
    {thinking}
    {permission}
  </div><div>
    <button class="btn line-btn" type="button" id="stop-run" hidden>停止</button>
    <button class="btn solid send" type="submit" disabled aria-label="发送" title="发送">{up}</button>
  </div></div>
</form>"#,
        clip = icon("clip"), up = icon("up"), close = icon("close"),
        thinking = thinking_button(thinking),
        permission = select(
            r#"id="tool-permission" aria-label="工具审批方式" title="工具审批方式：下一轮生效，生成中不可修改""#,
            &permission_options(permission),
        ),
    )
}

const COMMON_SCRIPT: &str = r#"
	function post(value){ aitoolIpc.postMessage(JSON.stringify(value)); }
(function(){
  var seen=new Set();
  var reduced=window.matchMedia?window.matchMedia('(prefers-reduced-motion: reduce)'):null;
  function motionOK(){ return !reduced||!reduced.matches; }
  window.motionOK=motionOK;
  window.replayMotion=function(node,className,index){
    if(!node||!node.classList||!motionOK()){ return; }
    var token=(node.__motionToken||0)+1;
    node.__motionToken=token;
    node.classList.remove(className);
    if(index!==undefined){ node.style.setProperty('--motion-order',Math.max(0,index)); }
    void node.offsetWidth;
    node.classList.add(className);
    var cleanup=function(event){
      if(event.target!==node){ return; }
      node.removeEventListener('animationend',cleanup);
      if(node.__motionToken===token){ node.classList.remove(className); }
    };
    node.addEventListener('animationend',cleanup);
  };
  window.snapshotDialog=function(dialog){
    if(!dialog||!dialog.open||!motionOK()){ return; }
    var rect=dialog.getBoundingClientRect();
    document.querySelectorAll('.dialog-ghost,.dialog-scrim-ghost').forEach(function(node){ node.remove(); });
    var ghost=dialog.cloneNode(true),scrim=document.createElement('div');
    ghost.removeAttribute('id');
    ghost.removeAttribute('open');
    ghost.querySelectorAll('[id]').forEach(function(node){ node.removeAttribute('id'); });
    ghost.className='confirm-dialog dialog-ghost';
    ghost.setAttribute('aria-hidden','true');
    ghost.setAttribute('inert','');
    ghost.inert=true;
    ghost.style.left=rect.left+'px';
    ghost.style.top=rect.top+'px';
    ghost.style.width=rect.width+'px';
    ghost.style.height=rect.height+'px';
    scrim.className='dialog-scrim-ghost';
    scrim.setAttribute('aria-hidden','true');
    document.body.append(scrim,ghost);
    var cleaned=false;
    function cleanup(){
      if(cleaned){ return; }
      cleaned=true;
      ghost.remove(); scrim.remove();
    }
    ghost.addEventListener('animationend',cleanup);
    setTimeout(cleanup,500);
  };
  window.updateNotice=function(node,text){
    if(!node){ return; }
    clearTimeout(node.__noticeTimer);
    if(!text){
      if(node.hidden){ node.classList.remove('is-leaving'); return; }
      if(!motionOK()){ node.hidden=true; node.classList.remove('is-leaving','is-arriving'); return; }
      node.classList.remove('is-arriving');
      node.classList.add('is-leaving');
      node.__noticeTimer=setTimeout(function(){
        if(node.classList.contains('is-leaving')){
          node.hidden=true;
          node.classList.remove('is-leaving');
        }
      },180);
      return;
    }
    var changed=node.hidden||node.textContent!==text;
    node.classList.remove('is-leaving');
    node.textContent=text;
    node.hidden=false;
    if(changed){ window.replayMotion(node,'is-arriving'); }
  };
  var permissionConfirmed='';
  function collect(root,mode){
    if(!root||!root.querySelectorAll){ return; }
    var fresh=new Set(), nodes=[];
    root.querySelectorAll('[data-run]').forEach(function(node){
      var run=node.getAttribute('data-run');
      if(!run){ return; }
      if(!seen.has(run)){ fresh.add(run); }
      seen.add(run);
      nodes.push(node);
    });
    if(mode==='new'&&fresh.size&&motionOK()){
      nodes.forEach(function(node){
        if(!fresh.has(node.getAttribute('data-run'))){ return; }
        node.classList.add('is-new');
        var clearNew=function(event){
          if(event.target!==node){ return; }
          node.removeEventListener('animationend',clearNew);
          node.classList.remove('is-new');
        };
        node.addEventListener('animationend',clearNew);
      });
    }
  }
  window.markNewRuns=function(root){ collect(root,'new'); };
  window.rememberRuns=function(root){ collect(root,'seen'); };
  collect(document,'seen');
})();
/* 自绘下拉菜单：原生 select 保留值与表单语义，弹出层改用 DOM，
   让滚动条继承全局样式，并给开关和选项逐项入场一套完整的非线性动效。 */
(function(){
  if(!document.querySelector('.select-wrap > select')){ return; }
  if(window.matchMedia && window.matchMedia('(forced-colors: active)').matches){ return; }
  var reduced=window.matchMedia ? window.matchMedia('(prefers-reduced-motion: reduce)') : {matches:false};
  var openSelect=null, serial=0, repositionFrame=0, typeBuffer='', typeAt=0;
  function enabledOptions(select){
    return Array.prototype.filter.call(select.__selectMenu.querySelectorAll('.select-option'),function(option){
      return !option.disabled;
    });
  }
  function renderMenu(select){
    var menu=select.__selectMenu;
    menu.textContent='';
    Array.prototype.forEach.call(select.options,function(item,index){
      var option=document.createElement('button');
      option.type='button';
      option.className='select-option';
      option.id=menu.id+'-opt-'+index;
      option.setAttribute('role','option');
      option.setAttribute('aria-selected',item.selected?'true':'false');
      option.setAttribute('tabindex','-1');
      option.dataset.index=String(index);
      option.disabled=item.disabled;
      if(item.disabled){ option.setAttribute('aria-disabled','true'); }
      option.style.setProperty('--select-option-index',String(index));
      option.textContent=item.textContent;
      menu.append(option);
    });
  }
  function selectedIndex(select){
    var enabled=enabledOptions(select);
    var selected=select.__selectMenu.querySelector('.select-option[data-index="'+select.selectedIndex+'"]');
    var index=Array.prototype.indexOf.call(enabled,selected);
    return index<0?0:index;
  }
  function setActive(select,index,scroll){
    var menu=select.__selectMenu, enabled=enabledOptions(select);
    var all=menu.querySelectorAll('.select-option');
    if(!enabled.length){ select.removeAttribute('aria-activedescendant'); return; }
    index=Math.max(0,Math.min(enabled.length-1,index));
    var active=enabled[index];
    Array.prototype.forEach.call(all,function(option){ option.classList.toggle('is-active',option===active); });
    select.__selectActive=index;
    select.setAttribute('aria-activedescendant',active.id);
    if(scroll){
      var top=active.offsetTop;
      if(top<menu.scrollTop){ menu.scrollTop=Math.max(0,top-6); }
      else if(top+active.offsetHeight>menu.scrollTop+menu.clientHeight){
        menu.scrollTop=top+active.offsetHeight-menu.clientHeight+6;
      }
    }
  }
  function place(select){
    var menu=select.__selectMenu;
    var anchor=select.getBoundingClientRect();
    var viewportWidth=Math.min(window.innerWidth,document.documentElement.clientWidth||window.innerWidth);
    var viewportHeight=window.innerHeight;
    var margin=8, gap=6;
    var width=Math.min(Math.max(anchor.width,144),Math.max(120,viewportWidth-margin*2));
    var scroll=menu.scrollTop;
    menu.style.width=Math.round(width)+'px';
    menu.style.maxHeight='none';
    var natural=menu.scrollHeight;
    var below=Math.max(0,viewportHeight-anchor.bottom-gap-margin);
    var above=Math.max(0,anchor.top-gap-margin);
    var useAbove=below<Math.min(natural,180)&&above>below;
    var available=useAbove?above:below;
    menu.style.maxHeight=Math.round(Math.max(24,Math.min(264,available)))+'px';
    var height=menu.offsetHeight;
    if(!useAbove&&below<height&&above>below){
      useAbove=true; available=above;
      menu.style.maxHeight=Math.round(Math.max(24,Math.min(264,available)))+'px';
      height=menu.offsetHeight;
    }
    var left=Math.max(margin,Math.min(anchor.left,Math.max(margin,viewportWidth-margin-width)));
    var top=useAbove?anchor.top-gap-height:anchor.bottom+gap;
    top=Math.max(margin,Math.min(top,Math.max(margin,viewportHeight-margin-height)));
    menu.style.left=Math.round(left)+'px';
    menu.style.top=Math.round(top)+'px';
    menu.dataset.placement=useAbove?'top':'bottom';
    menu.style.setProperty('--select-origin-x',Math.round(Math.max(0,Math.min(width,anchor.left+anchor.width/2-left)))+'px');
    menu.style.setProperty('--select-origin-y',useAbove?'100%':'0%');
    menu.style.setProperty('--select-shift',useAbove?'7px':'-7px');
    menu.scrollTop=scroll;
  }
  function finishClose(select){
    var menu=select.__selectMenu;
    clearTimeout(select.__selectCloseTimer);
    if(menu&&menu.classList.contains('is-closing')){ menu.classList.remove('is-closing'); }
  }
  function close(select,immediate){
    if(!select||!select.__selectMenu){ return; }
    var menu=select.__selectMenu;
    if(openSelect===select){ openSelect=null; }
    select.setAttribute('aria-expanded','false');
    select.removeAttribute('aria-activedescendant');
    menu.setAttribute('aria-hidden','true');
    clearTimeout(select.__selectCloseTimer);
    if(immediate||reduced.matches||!menu.classList.contains('is-open')){
      menu.classList.remove('is-open','is-closing');
      return;
    }
    menu.classList.remove('is-open','is-closing');
    void menu.offsetWidth;
    menu.classList.add('is-closing');
    select.__selectCloseTimer=setTimeout(function(){ finishClose(select); },240);
  }
  function open(select,index){
    if(!select||select.disabled||!select.__selectMenu){ return; }
    if(openSelect===select&&select.getAttribute('aria-expanded')==='true'){
      setActive(select,select.__selectActive===undefined?selectedIndex(select):select.__selectActive,true);
      return;
    }
    if(openSelect&&openSelect!==select){ close(openSelect,true); }
    var menu=select.__selectMenu;
    clearTimeout(select.__selectCloseTimer);
    menu.classList.remove('is-open','is-closing');
    renderMenu(select);
    place(select);
    select.__selectActive=index===undefined?selectedIndex(select):index;
    var enabled=enabledOptions(select);
    var active=enabled[select.__selectActive];
    if(active){
      menu.scrollTop=Math.max(0,active.offsetTop-(menu.clientHeight-active.offsetHeight)/2);
    }
    menu.setAttribute('aria-hidden','false');
    select.setAttribute('aria-expanded','true');
    openSelect=select;
    void menu.offsetWidth;
    menu.classList.add('is-open');
    setActive(select,select.__selectActive,false);
  }
  function choose(select,option){
    var item=select.options[Number(option.dataset.index)];
    if(!item||item.disabled){ return; }
    if(select.value!==item.value){
      select.value=item.value;
      select.dispatchEvent(new Event('input',{bubbles:true}));
      select.dispatchEvent(new Event('change',{bubbles:true}));
    }
    close(select);
  }
  function typeSelect(select,key){
    var now=Date.now();
    if(now-typeAt>650){ typeBuffer=''; }
    typeBuffer+=key.toLowerCase(); typeAt=now;
    var enabled=enabledOptions(select);
    for(var index=0;index<enabled.length;index++){
      if(enabled[index].textContent.trim().toLowerCase().indexOf(typeBuffer)===0){
        setActive(select,index,true); return;
      }
    }
  }
  function handleKey(select,event){
    var openNow=openSelect===select&&select.getAttribute('aria-expanded')==='true';
    if(event.key==='F4'||(event.altKey&&(event.key==='ArrowDown'||event.key==='ArrowUp'))){
      event.preventDefault(); event.stopPropagation();
      if(openNow){ close(select); }else{ open(select); }
      return;
    }
    if(event.key==='Escape'&&openNow){
      event.preventDefault(); event.stopPropagation();
      close(select); return;
    }
    if(select.disabled){ return; }
    if(!openNow){
      if(event.key==='ArrowDown'||event.key==='ArrowUp'||event.key==='Enter'||event.key===' '){
        event.preventDefault(); event.stopPropagation(); open(select); return;
      }
      if(event.key.length===1&&!event.ctrlKey&&!event.altKey&&!event.metaKey){
        event.preventDefault(); event.stopPropagation(); open(select); typeSelect(select,event.key); return;
      }
      return;
    }
    var enabled=enabledOptions(select);
    if(!enabled.length){ return; }
    var current=select.__selectActive||0;
    if(event.key==='ArrowDown'){
      event.preventDefault(); event.stopPropagation();
      setActive(select,Math.min(enabled.length-1,current+1),true); return;
    }
    if(event.key==='ArrowUp'){
      event.preventDefault(); event.stopPropagation();
      setActive(select,Math.max(0,current-1),true); return;
    }
    if(event.key==='Home'||event.key==='End'||event.key==='PageDown'||event.key==='PageUp'){
      event.preventDefault(); event.stopPropagation();
      var next=event.key==='Home'?0:event.key==='End'?enabled.length-1:
        event.key==='PageDown'?Math.min(enabled.length-1,current+5):Math.max(0,current-5);
      setActive(select,next,true); return;
    }
    if(event.key==='Enter'||event.key===' '){
      event.preventDefault(); event.stopPropagation();
      choose(select,enabled[current]||enabled[0]); return;
    }
    if(event.key==='Tab'){ close(select); return; }
    if(event.key.length===1&&!event.ctrlKey&&!event.altKey&&!event.metaKey){
      event.preventDefault(); event.stopPropagation(); typeSelect(select,event.key);
    }
  }
  function enhance(select){
    if(select.__selectMenu||!select.closest('.select-wrap')){ return; }
    var menu=document.createElement('div');
    menu.className='select-menu';
    menu.id='aitool-select-'+(++serial);
    menu.setAttribute('role','listbox');
    menu.setAttribute('aria-hidden','true');
    menu.addEventListener('mousedown',function(event){
      // 只拦住选项区的默认行为，保留滚动条拖动能力。
      if(event.target!==menu||event.offsetX<menu.clientWidth){ event.preventDefault(); }
    });
    menu.addEventListener('click',function(event){
      var option=event.target.closest('.select-option');
      if(!option||option.disabled||openSelect!==select){ return; }
      choose(select,option);
    });
    menu.addEventListener('animationend',function(event){
      if(event.target!==menu||!menu.classList.contains('is-closing')){ return; }
      finishClose(select);
    });
    document.body.append(menu);
    select.__selectMenu=menu;
    select.setAttribute('aria-haspopup','listbox');
    select.setAttribute('aria-expanded','false');
    select.setAttribute('aria-controls',menu.id);
    select.addEventListener('mousedown',function(event){
      if(event.button!==0){ return; }
      event.preventDefault();
      select.focus({preventScroll:true});
    });
    select.addEventListener('click',function(event){
      event.preventDefault(); event.stopPropagation();
      select.focus({preventScroll:true});
      if(select.disabled){ return; }
      if(openSelect===select){ close(select); }else{ open(select); }
    });
    select.addEventListener('keydown',function(event){ handleKey(select,event); });
    select.addEventListener('blur',function(){ if(openSelect===select){ close(select); } });
  }
  document.addEventListener('pointerdown',function(event){
    if(!openSelect){ return; }
    if(event.target===openSelect||openSelect.__selectMenu.contains(event.target)){ return; }
    close(openSelect);
  },true);
  window.addEventListener('resize',function(){ if(openSelect){ place(openSelect); } });
  document.addEventListener('scroll',function(event){
    if(!openSelect||(event.target&&event.target===openSelect.__selectMenu)||repositionFrame){ return; }
    repositionFrame=requestAnimationFrame(function(){
      repositionFrame=0;
      if(!openSelect){ return; }
      var rect=openSelect.getBoundingClientRect();
      if(!openSelect.isConnected||rect.bottom<0||rect.top>window.innerHeight){
        close(openSelect,true); return;
      }
      place(openSelect);
    });
  },true);
  window.addEventListener('blur',function(){ if(openSelect){ close(openSelect,true); } });
  Array.prototype.forEach.call(document.querySelectorAll('.select-wrap > select'),enhance);
})();
function bindComposer(){
  var draft=document.getElementById('draft');
  var composer=document.getElementById('composer');
  var button=composer.querySelector('.send');
  var stop=document.getElementById('stop-run');
  var pick=document.getElementById('pick-attachments');
  var chips=document.getElementById('attachment-chips');
  var permission=document.getElementById('tool-permission');
  var permissionBusy=false;
  var draftKey='', drafts=new Map();
  var pending=null, composing=false, running=false, picking=null, pickToken=0, pasteToken=0;
  var files=[];
  var seenFiles=new WeakSet();
  var pastes={};
  function notice(text){
    var show=window.setPanelNotice||window.setNotice;
    if(show){ show(text); }
  }
  function update(){
    button.disabled=running||!!pending||!!picking||(!draft.value.trim()&&!files.length);
    pick.disabled=!!pending||!!picking||files.length>=4;
    if(permission){ permission.disabled=running||!!pending||permissionBusy; }
  }
  function renderFiles(){
    chips.textContent='';
    chips.hidden=!files.length;
    files.forEach(function(file,index){
      var chip=document.createElement('span'), title=document.createElement('span'), remove=document.createElement('button');
      var fresh=!seenFiles.has(file);
      seenFiles.add(file);
      chip.className='attachment-chip';
      title.textContent=file.name;
      title.setAttribute('data-tip',file.name);
      remove.type='button';
      remove.className='icon-btn';
      remove.append(composer.querySelector('#remove-attachment-icon').content.cloneNode(true));
      remove.setAttribute('aria-label','移除 '+file.name);
      remove.disabled=!!pending;
      remove.addEventListener('click',function(){
        if(pending){ return; }
        files.splice(index,1);
        renderFiles();
      });
      chip.append(title,remove);
      chips.append(chip);
      if(fresh){ window.replayMotion(chip,'is-arriving',index); }
    });
    update();
  }
  pick.addEventListener('click',function(){
    if(pick.disabled){ return; }
    picking={token:++pickToken,key:draftKey};
    update();
    post({kind:'pick-attachments',token:picking.token,remaining:4-files.length,
      byteBudget:20971520-files.reduce(function(sum,file){return sum+file.size;},0)});
  });
  window.addAttachments=function(token,error,batch){
    if(!picking||picking.token!==token){ return; }
    var key=picking.key;
    picking=null;
    if(error){ notice(error); }
    if(key===draftKey&&!error&&batch.length){ files=files.concat(batch); }
    renderFiles();
  };
  draft.addEventListener('paste',function(event){
    if(!event.clipboardData){ return; }
    event.preventDefault();
    var token=++pasteToken;
    pastes[token]=draftKey;
    post({kind:'paste-clipboard',token:token,remaining:4-files.length,
      byteBudget:20971520-files.reduce(function(sum,file){return sum+file.size;},0)});
  });
  function insertPasted(text){
    var start=draft.selectionStart, end=draft.selectionEnd;
    if(start==null||end==null){ start=end=draft.value.length; }
    draft.setRangeText(text,start,end,'end');
    update();
  }
  window.applyPaste=function(token,error,text,batch){
    if(!Object.prototype.hasOwnProperty.call(pastes,token)){ return; }
    var key=pastes[token];
    delete pastes[token];
    if(key!==draftKey){ return; }
    if(error){ notice(error); return; }
    if(typeof text==='string'&&text.length){ insertPasted(text); }
    if(batch&&batch.length){
      if(pending){ notice('正在发送，暂时不能添加附件。'); return; }
      var room=4-files.length;
      if(room<=0){ notice('最多添加 4 个附件，请先发送或移除已有附件。'); return; }
      if(batch.length>room){ notice('最多添加 4 个附件，超出部分没有加入。'); batch=batch.slice(0,room); }
      files=files.concat(batch);
      renderFiles();
    }
  };
  window.setRunning=function(value){
    running=!!value;
    stop.hidden=!running;
    button.hidden=running;
    if(running){ window.replayMotion(stop,'is-arriving'); }
    update();
  };
  window.setPermissionBusy=function(value){
    permissionBusy=!!value;
    update();
  };
  if(permission){
    permissionConfirmed=permission.value;
    permission.addEventListener('change',function(){
      post({kind:'tool-permission',value:permission.value});
    });
  }
  stop.addEventListener('click',function(){post({kind:'stop'});});
  draft.addEventListener('input',update);
  draft.addEventListener('compositionstart',function(){ composing=true; });
  draft.addEventListener('compositionend',function(){ composing=false; update(); });
  composer.addEventListener('submit',function(event){
    event.preventDefault();
    if(running||pending||picking||composing||(!draft.value.trim()&&!files.length)){ return; }
    var input=draft.value.trim();
    pending={key:draftKey,input:input,text:input||'请查看附件。'};
    renderFiles();
    window.replayMotion(composer,'is-launching');
    post({kind:'send',text:pending.text,
      attachments:files.map(function(file){return {name:file.name,data:file.data};})});
  });
  draft.addEventListener('keydown',function(event){
    if(event.key==='Enter'&&!event.shiftKey&&!event.isComposing&&!composing&&event.keyCode!==229){
      event.preventDefault();
      composer.requestSubmit();
    }
  });
  window.finishSend=function(accepted,sent){
    if(accepted&&pending&&pending.text===sent){
      if(pending.key===draftKey){
        if(draft.value.trim()===pending.input){ draft.value=''; }
        files=[];
      }else{
        var saved=drafts.get(pending.key);
        if(saved){
          if(saved.text.trim()===pending.input){ saved.text=''; }
          saved.files=[];
          if(!saved.text){ drafts.delete(pending.key); }
        }
      }
    }
    if(accepted&&window.setPanelNotice){ window.setPanelNotice(''); }
    pending=null;
    renderFiles();
  };
  window.switchDraft=function(key){
    key=key||'';
    if(key===draftKey){ return; }
    if(draft.value||files.length){ drafts.set(draftKey,{text:draft.value,files:files}); }
    else{ drafts.delete(draftKey); }
    draftKey=key;
    var resumed=drafts.get(key);
    draft.value=resumed?resumed.text:'';
    files=resumed?resumed.files:[];
    renderFiles();
  };
  window.forgetDraft=function(key){
    drafts.delete(key);
    Object.keys(pastes).forEach(function(token){
      if(pastes[token]===key){ delete pastes[token]; }
    });
    if(key===draftKey){
      draft.value='';
      files=[];
      if(pending?.key===key){ pending=null; }
      if(picking?.key===key){ picking=null; }
      renderFiles();
    }
  };
  update();
}
  function workRowKey(row){
    return row.getAttribute('data-work-key')||row.getAttribute('data-source-run')||'';
  }
  function adoptAttributes(live,fresh){
    // 新回合的入场动画（is-new）由 markNewRuns 挂的 animationend 负责收尾；流式补丁每批都会
    // 拿新模板的 class 覆盖属性，不能把还没播完的入场动画中途取消。行加入工作链时的
    // is-arriving 同理：工具状态一变就会换 class，换掉它动画会被当场掐断。
    adoptClassName(live,fresh);
    Array.from(live.attributes).forEach(function(attr){
      if(attr.name==='class'){ return; }
      if(!fresh.hasAttribute(attr.name)){ live.removeAttribute(attr.name); }
    });
    Array.from(fresh.attributes).forEach(function(attr){
      if(attr.name==='class'){ return; }
      if(live.getAttribute(attr.name)!==attr.value){ live.setAttribute(attr.name,attr.value); }
    });
  }
  function adoptClassName(live,fresh){
    var next=fresh.getAttribute('class')||'';
    ['is-new','is-arriving'].forEach(function(name){
      if(live.classList.contains(name)&&!fresh.classList.contains(name)){ next=next?next+' '+name:name; }
    });
    if((live.getAttribute('class')||'')!==next){
      if(next){ live.setAttribute('class',next); }else{ live.removeAttribute('class'); }
    }
  }
  function reorderLiveChildren(parent,desired){
    // 先摘掉不该留的节点，再按目标顺序就位。已经站在正确位置上的节点绝不 insertBefore：
    // 移动一个 live 节点（哪怕落点没变）会让它脱离-重挂 DOM，内部 CSS 动画全部从头播放。
    var wanted=new Set(desired);
    var child=parent.firstChild;
    while(child){
      var next=child.nextSibling;
      if(!wanted.has(child)){ parent.removeChild(child); }
      child=next;
    }
    var cursor=parent.firstChild;
    desired.forEach(function(node){
      if(node===cursor){ cursor=cursor.nextSibling; }
      else{ parent.insertBefore(node,cursor); }
    });
    while(cursor){
      var rest=cursor.nextSibling;
      cursor.remove();
      cursor=rest;
    }
  }
  function syncWorkRow(live,fresh){
    adoptClassName(live,fresh);
    if(live.matches('.work-tool')){
      var liveLabel=live.querySelector('.work-label'), freshLabel=fresh.querySelector('.work-label');
      if(liveLabel&&freshLabel&&liveLabel.textContent!==freshLabel.textContent){
        liveLabel.textContent=freshLabel.textContent;
      }
      var liveState=live.querySelector('.work-state'), freshState=fresh.querySelector('.work-state');
      if(liveState&&freshState&&liveState.innerHTML!==freshState.innerHTML){
        liveState.innerHTML=freshState.innerHTML;
      }
      var liveIcon=live.querySelector('.work-icon'), freshIcon=fresh.querySelector('.work-icon');
      if(liveIcon&&freshIcon&&liveIcon.innerHTML!==freshIcon.innerHTML){
        liveIcon.innerHTML=freshIcon.innerHTML;
      }
      return true;
    }
    if(live.matches('.work-text')){
      if(live.innerHTML!==fresh.innerHTML){ live.innerHTML=fresh.innerHTML; }
      return true;
    }
    if(live.matches('.work-thinking')){
      var liveSummary=live.querySelector(':scope > summary'), freshSummary=fresh.querySelector(':scope > summary');
      var liveBody=live.querySelector(':scope > .reasoning-text'), freshBody=fresh.querySelector(':scope > .reasoning-text');
      if(!liveSummary||!freshSummary||!liveBody||!freshBody){ return false; }
      var liveSpans=liveSummary.querySelectorAll(':scope > span'), freshSpans=freshSummary.querySelectorAll(':scope > span');
      var liveText=liveSpans[liveSpans.length-1], freshText=freshSpans[freshSpans.length-1];
      if(liveText&&freshText&&liveText.textContent!==freshText.textContent){
        liveText.textContent=freshText.textContent;
      }
      var liveIcon=liveSummary.querySelector('.work-icon'), freshIcon=freshSummary.querySelector('.work-icon');
      if(liveIcon&&freshIcon&&liveIcon.innerHTML!==freshIcon.innerHTML){
        liveIcon.innerHTML=freshIcon.innerHTML;
      }
      if(liveBody.textContent!==freshBody.textContent){ liveBody.textContent=freshBody.textContent; }
      return true;
    }
    return false;
  }
  function syncWorkChain(live,fresh){
    var liveCount=live.querySelector(':scope > .work-chain-head > .work-chain-count');
    var freshCount=fresh.querySelector(':scope > .work-chain-head > .work-chain-count');
    if(liveCount&&freshCount&&liveCount.textContent!==freshCount.textContent){
      liveCount.textContent=freshCount.textContent;
    }
    var liveBody=live.querySelector(':scope > .work-chain-body');
    var freshBody=fresh.querySelector(':scope > .work-chain-body');
    if(!liveBody||!freshBody){ return false; }
    var byKey=new Map();
    Array.from(liveBody.children).forEach(function(row){
      var key=workRowKey(row);
      if(key){ byKey.set(key,row); }
    });
    var used=new Set(), desired=[], added=[];
    Array.from(freshBody.children).forEach(function(freshRow){
      var key=workRowKey(freshRow);
      var liveRow=key?byKey.get(key):null;
      if(liveRow&&!used.has(key)&&liveRow.tagName===freshRow.tagName&&
         liveRow.matches('.work-tool')===freshRow.matches('.work-tool')&&
         liveRow.matches('.work-text')===freshRow.matches('.work-text')&&
         liveRow.matches('.work-thinking')===freshRow.matches('.work-thinking')){
        used.add(key);
        if(syncWorkRow(liveRow,freshRow)){ desired.push(liveRow); return; }
      }
      desired.push(freshRow);
      added.push(freshRow);
    });
    reorderLiveChildren(liveBody,desired);
    added.forEach(function(row,index){ window.replayMotion(row,'is-arriving',index); });
    return true;
  }
  function responsePartKey(node){
    if(!node||node.nodeType!==1){ return ''; }
    if(node.matches('.work-chain')){ return 'chain'; }
    if(node.matches('.answer-text')){ return 'answer'; }
    if(node.matches('.reply-progress')){ return 'progress'; }
    if(node.matches('.reply-note')){ return 'note'; }
    if(node.matches('.lookup-label')){ return 'lookup'; }
    if(node.matches('.response-toolbar')){ return 'toolbar'; }
    return '';
  }
  function syncResponsePart(live,fresh){
    if(live.matches('.work-chain')){ return syncWorkChain(live,fresh); }
    adoptAttributes(live,fresh);
    if(live.matches('.reply-progress')){
      var stream=live.querySelector(':scope > .stream');
      if(!stream){
        var freshStream=fresh.querySelector(':scope > .stream');
        if(freshStream){ stream=freshStream; live.appendChild(stream); }
      }
      Array.from(live.childNodes).forEach(function(child){
        if(child!==stream){ child.remove(); }
      });
      var label=document.createTextNode(fresh.textContent);
      if(stream){ live.insertBefore(label,stream); }
      else{ live.appendChild(label); }
      return true;
    }
    if(live.innerHTML!==fresh.innerHTML){ live.innerHTML=fresh.innerHTML; }
    return true;
  }
  function assistantRowIn(node){
    if(!node||node.nodeType!==1||!node.matches){ return null; }
    var rows=node.matches('.assistant-row[data-run]')?[node]:Array.from(node.querySelectorAll('.assistant-row[data-run]'));
    return rows.length===1?rows[0]:null;
  }
  function syncAssistantRow(liveRow,freshRow){
    var liveResponse=liveRow.querySelector(':scope > .response');
    var freshResponse=freshRow.querySelector(':scope > .response');
    if(!liveResponse||!freshResponse){ return false; }
    var liveParts=new Map();
    Array.from(liveResponse.children).forEach(function(node){
      var key=responsePartKey(node);
      if(key&&!liveParts.has(key)){ liveParts.set(key,node); }
    });
    var used=new Set(), desired=[], added=[];
    Array.from(freshResponse.childNodes).forEach(function(node){
      var key=responsePartKey(node), liveNode=key?liveParts.get(key):null;
      if(liveNode&&!used.has(key)&&liveNode.tagName===node.tagName&&syncResponsePart(liveNode,node)){
        used.add(key);
        desired.push(liveNode);
      }else{
        desired.push(node);
        if(node.nodeType===1){ added.push(node); }
      }
    });
    // 第一批思考/工具出现前，占位回复只有进度和空正文。这时也要原地补上工作链，
    // 否则第一条增量会退回整段 innerHTML，用户消息、旧回复和占位行全被重建。
    if(!used.has('answer')){ return false; }
    adoptAttributes(liveRow,freshRow);
    adoptAttributes(liveResponse,freshResponse);
    reorderLiveChildren(liveResponse,desired);
    added.forEach(function(node,index){ window.replayMotion(node,'is-arriving',index); });
    return true;
  }
  /* 搜索、解释、翻译回合外面还套着卡片容器，小窗正文还包着 #current-answer：
     补丁要顺着容器找到工作链所在的那一行，保留整条外层节点，只同步属性和内容。 */
  function syncTurnShell(live,fresh,liveRow,freshRow){
    if(live.nodeType!==1||fresh.nodeType!==1||live.tagName!==fresh.tagName){ return false; }
    adoptAttributes(live,fresh);
    if(live===liveRow){ return fresh===freshRow&&syncAssistantRow(live,fresh); }
    var livePath=null, freshPath=null;
    Array.from(live.children).forEach(function(child){
      if(!livePath&&(child===liveRow||child.contains(liveRow))){ livePath=child; }
    });
    Array.from(fresh.children).forEach(function(child){
      if(!freshPath&&(child===freshRow||child.contains(freshRow))){ freshPath=child; }
    });
    if(!livePath||!freshPath){ return false; }
    // 外层卡片（检索回合的方向、锚点，翻译回合的语向、原文折叠）里除了正在流式更新的
    // 那一行，其余内容必须原样不变才继续原地补丁；例如重译换了目标语言，整张卡片按新模板
    // 重建，不能留着旧标题只换正文。
    if(live.childNodes.length!==fresh.childNodes.length){ return false; }
    for(var index=0;index<live.children.length;index++){
      var liveChild=live.children[index], freshChild=fresh.children[index];
      if(liveChild===livePath){
        if(freshChild!==freshPath){ return false; }
      }else if(!freshChild||liveChild.tagName!==freshChild.tagName||
               liveChild.innerHTML!==freshChild.innerHTML||
               liveChild.getAttribute('class')!==freshChild.getAttribute('class')){
        return false;
      }
    }
    return syncTurnShell(livePath,freshPath,liveRow,freshRow);
  }
  /* 每个顶层节点用稳定身份对账：用户消息、助手行（含尚无工作链的占位行）、外包卡片、
     审批卡、顶层来源折叠。没有身份或不认识的节点才按新模板替换。 */
  function topKey(node){
    if(!node||node.nodeType!==1){ return ''; }
    var run=node.getAttribute('data-run');
    if(run){
      if(node.matches('.user-row')){ return 'user:'+run; }
      if(node.matches('.assistant-row')){ return 'assistant:'+run; }
      return node.tagName+':'+run;
    }
    var token=node.getAttribute('data-approval');
    if(token){ return 'approval:'+token; }
    if(node.matches('details[data-source-run]')){ return 'source:'+node.getAttribute('data-source-run'); }
    var row=assistantRowIn(node);
    return row?'wrap:'+node.tagName+':'+row.getAttribute('data-run'):'';
  }
  function patchLiveTranscript(content,html){
    var byKey=new Map();
    Array.from(content.children).forEach(function(node){
      var key=topKey(node);
      if(key&&!byKey.has(key)){ byKey.set(key,node); }
    });
    if(!byKey.size){ return false; }
    var template=document.createElement('template');
    template.innerHTML=html;
    var fresh=template.content, used=new Set(), desired=[], patched=false;
    Array.from(fresh.childNodes).forEach(function(freshTop){
      if(freshTop.nodeType!==1){ desired.push(freshTop); return; }
      var key=topKey(freshTop);
      var liveTop=key?byKey.get(key):null;
      if(!liveTop||used.has(key)||liveTop.tagName!==freshTop.tagName){ desired.push(freshTop); return; }
      var freshRow=assistantRowIn(freshTop);
      if(!freshRow){
        if(liveTop.innerHTML!==freshTop.innerHTML){ desired.push(freshTop); return; }
        adoptAttributes(liveTop,freshTop);
        used.add(key); patched=true; desired.push(liveTop);
        return;
      }
      var run=freshRow.getAttribute('data-run');
      var liveRow=assistantRowIn(liveTop);
      if(!liveRow||liveRow.getAttribute('data-run')!==run){ desired.push(freshTop); return; }
      if(syncTurnShell(liveTop,freshTop,liveRow,freshRow)){
        used.add(key);
        patched=true;
        desired.push(liveTop);
      }else{
        desired.push(freshTop);
      }
    });
    if(!patched){ return false; }
    reorderLiveChildren(content,desired);
    return true;
  }
  /* 流式 token 的渐强：每块文字记住每个字符是什么时候到的。每次补丁后，把还处在
     渐强窗口里的字符重新包成带负延迟的 span——就算容器每批都被整段重画，新节点
     也落在同一进度上，不会因为节点被换掉而闪回全亮或从头再播。 */
  var tokenMotionMs=0;
  function tokenDuration(){
    if(tokenMotionMs){ return tokenMotionMs; }
    var raw=getComputedStyle(document.documentElement).getPropertyValue('--dur-token');
    tokenMotionMs=parseFloat(raw);
    if(!(tokenMotionMs>0)){ tokenMotionMs=560; }
    return tokenMotionMs;
  }
  function tokenBlocks(root){
    return Array.prototype.slice.call(root.querySelectorAll('.answer-text, .reasoning-text, .work-text, .work-tool > .work-label, .work-thinking > summary > span:nth-child(3)'));
  }
  function flattenTokens(node){
    var spans=node.querySelectorAll('span.tok-in');
    if(!spans.length){ return; }
    Array.prototype.forEach.call(spans,function(span){
      span.parentNode.replaceChild(document.createTextNode(span.textContent),span);
    });
    node.normalize();
  }
  function tokenState(node,text,now,animate){
    var state=node.__tokenState;
    if(!state){
      state={text:text,times:new Float64Array(text.length),peak:animate?now:-Infinity};
      // 已落定的字符用 -Infinity 而不是 0：页面刚打开、now-duration 仍是负数时，
      // 时间戳 0 会被当成「刚到达」，整段旧文字都会重新渐强一遍。
      state.times.fill(animate?now:-Infinity);
      node.__tokenState=state;
      return state;
    }
    if(state.text===text){ return state; }
    var old=state.text, oldTimes=state.times;
    var times=new Float64Array(text.length), added=false;
    if(text.lastIndexOf(old,0)===0){
      times.set(oldTimes.subarray(0,Math.min(old.length,text.length)));
      for(var i=old.length;i<text.length;i++){ times[i]=animate?now:-Infinity; }
      added=text.length>old.length;
    }else{
      var prefix=0;
      while(prefix<old.length&&prefix<text.length&&old.charAt(prefix)===text.charAt(prefix)){ prefix++; }
      var suffix=0;
      while(suffix<old.length-prefix&&suffix<text.length-prefix&&
            old.charAt(old.length-1-suffix)===text.charAt(text.length-1-suffix)){ suffix++; }
      for(var i=0;i<prefix;i++){ times[i]=oldTimes[i]; }
      for(var i=0;i<suffix;i++){ times[text.length-1-i]=oldTimes[old.length-1-i]; }
      var middle=text.length-prefix-suffix;
      for(var i=prefix;i<text.length-suffix;i++){ times[i]=animate?now:-Infinity; }
      added=middle>0;
    }
    state.text=text; state.times=times;
    if(added&&animate){ state.peak=now; }
    return state;
  }
  function wrapTokens(node,state,now,duration){
    flattenTokens(node);
    var times=state.times, total=state.text.length, limit=now-duration;
    var walker=document.createTreeWalker(node,NodeFilter.SHOW_TEXT,null);
    var textNode, offset=0, pending=[];
    while((textNode=walker.nextNode())){
      var data=textNode.data, start=offset, active=false;
      offset+=data.length;
      for(var i=start;i<start+data.length&&i<total;i++){
        if(times[i]>limit){ active=true; break; }
      }
      // Mermaid、MathJax 等富内容会往回复里注入 <svg>/<math>/<mjx-container>；往它们的
      // 文本节点里塞 <span> 会让公式或图形坏掉。这些节点照旧计入字符偏移，只是不包动画。
      if(active&&textNode.parentElement&&textNode.parentElement.closest('svg,math,.math,mjx-container')){ active=false; }
      pending.push({node:textNode,start:start,data:data,active:active});
    }
    pending.forEach(function(entry){
      if(!entry.active){ return; }
      var data=entry.data, start=entry.start, end=start+data.length;
      var fragment=document.createDocumentFragment(), i=start;
      while(i<end){
        var j=i+1;
        if(times[i]>limit){
          // 同一次到达的字符合成一个 span，token 内部不再拆散（英文连字、字距不受影响）。
          while(j<end&&times[j]>limit&&Math.abs(times[j]-times[i])<0.5){ j++; }
          var span=document.createElement('span');
          span.className='tok-in';
          span.style.animationDelay=Math.round(times[i]-now)+'ms';
          span.textContent=data.slice(i-start,j-start);
          fragment.appendChild(span);
        }else{
          while(j<end&&!(times[j]>limit)){ j++; }
          fragment.appendChild(document.createTextNode(data.slice(i-start,j-start)));
        }
        i=j;
      }
      entry.node.parentNode.replaceChild(fragment,entry.node);
    });
  }
  function revealTokens(root,animate){
    if(!root){ return; }
    var now=performance.now(), moving=window.motionOK?window.motionOK():true;
    var duration=tokenDuration();
    tokenBlocks(root).forEach(function(node){
      var text=node.textContent;
      if(!animate||!moving){
        tokenState(node,text,now,false);
        flattenTokens(node);
        return;
      }
      var state=tokenState(node,text,now,true);
      if(state.peak>now-duration){ wrapTokens(node,state,now,duration); }
      else{ flattenTokens(node); }
    });
  }
function followUpdate(scroller,content,html,force,resetSources){
  var follow=force||scroller.scrollHeight-scroller.scrollTop-scroller.clientHeight<30;
  var expanded=new Map(), positions=new Map(), focusedRun=null, focusedIndex=-1;
  var chainOpen=new Map();
  var focusable='summary,a,[tabindex]';
  if(!resetSources){
    content.querySelectorAll('details[data-source-run]').forEach(function(details){
      expanded.set(details.dataset.sourceRun,details.open);
      if(details.open){
        var text=details.querySelector('.reasoning-text');
        if(text){
          var atEnd=text.scrollTop>0&&text.scrollHeight-text.scrollTop-text.clientHeight<15;
          positions.set(details.dataset.sourceRun,atEnd?Infinity:text.scrollTop);
        }
      }
      if(details.contains(document.activeElement)){
        focusedRun=details.dataset.sourceRun;
        focusedIndex=Array.from(details.querySelectorAll(focusable)).indexOf(document.activeElement);
      }
    });
    // 工作流标题本身也能折叠：用户收起后，流式补丁或整段重画都不能把它重新撑开。
    content.querySelectorAll('details.work-chain[data-work-run]').forEach(function(details){
      chainOpen.set(details.dataset.workRun,details.open);
    });
  }
  /* 流式增量仍由服务端整段生成，但正在展示的工作链会按行键原地补丁，不拆掉
     正在阅读的节点；无法原地补丁时才回退整段 innerHTML。已经画好的富内容块
     也不能跟着被丢掉：同一类富内容、fallback 原文相同的块，把旧的已渲染节点
     搬到新位置复用（ECharts 实例挂在节点上，搬走后仍有效）。切会话等整页切换不沿用。 */
  var reused=new Map();
  var mathReused=new Map();
  if(!force){
    content.querySelectorAll('figure.rich-block[data-rich-state="ready"]').forEach(function(block){
      var code=block.querySelector('.rich-fallback code');
      var key=(block.getAttribute('data-rich')||'')+'\u0000'+(code?code.textContent:'');
      var list=reused.get(key);
      if(!list){ list=[]; reused.set(key,list); }
      list.push(block);
    });
    content.querySelectorAll('.math[data-math-state="ready"], .math[data-math-state="failed"]').forEach(function(node){
      var key=(node.classList.contains('math-display')?'D':'I')+'\\u0000'+(node.getAttribute('data-tex')||'');
      var list=mathReused.get(key);
      if(!list){ list=[]; mathReused.set(key,list); }
      list.push(node);
    });
  }
  var patched=false;
  if(!force&&!resetSources){ patched=patchLiveTranscript(content,html); }
  if(!patched){ content.innerHTML=html; }
  if(reused.size){
    reused.forEach(function(list){
      for(var index=list.length-1;index>=0;index--){
        if(list[index].isConnected){ list.splice(index,1); }
      }
    });
    content.querySelectorAll('figure.rich-block').forEach(function(block){
      var code=block.querySelector('.rich-fallback code');
      var key=(block.getAttribute('data-rich')||'')+'\u0000'+(code?code.textContent:'');
      var list=reused.get(key);
      if(list&&list.length&&block.parentNode){ block.parentNode.replaceChild(list.shift(),block); }
    });
  }
  if(mathReused.size){
    mathReused.forEach(function(list){
      for(var index=list.length-1;index>=0;index--){
        if(list[index].isConnected){ list.splice(index,1); }
      }
    });
    content.querySelectorAll('.math[data-math-state="pending"]').forEach(function(node){
      var key=(node.classList.contains('math-display')?'D':'I')+'\\u0000'+(node.getAttribute('data-tex')||'');
      var list=mathReused.get(key);
      if(list&&list.length&&node.parentNode){ node.parentNode.replaceChild(list.shift(),node); }
    });
  }
  if(resetSources){ window.rememberRuns(content); } else { window.markNewRuns(content); }
  if(expanded.size||focusedRun!==null){
    content.querySelectorAll('details[data-source-run]').forEach(function(details){
      if(expanded.has(details.dataset.sourceRun)){
        var wanted=expanded.get(details.dataset.sourceRun);
        if(details.open!==wanted){ details.open=wanted; }
      }
      var position=positions.get(details.dataset.sourceRun);
      var text=position===undefined?null:details.querySelector('.reasoning-text');
      if(text){ text.scrollTop=isFinite(position)?position:text.scrollHeight; }
      if(details.dataset.sourceRun===focusedRun&&focusedIndex>=0){
        details.querySelectorAll(focusable)[focusedIndex]?.focus({preventScroll:true});
      }
    });
  }
  if(chainOpen.size){
    content.querySelectorAll('details.work-chain[data-work-run]').forEach(function(details){
      var wanted=chainOpen.get(details.dataset.workRun);
      if(wanted!==undefined&&details.open!==wanted){ details.open=wanted; }
    });
  }
  if(window.enhanceMath){ window.enhanceMath(content); }
  if(window.enhanceRich){ window.enhanceRich(content); }
  revealTokens(content,patched&&!resetSources);
  if(follow){ scroller.scrollTop=scroller.scrollHeight; }
}
function copyReply(action,setNotice){
  var answer=action.closest('.assistant-row').querySelector('.answer-text');
  var text=window.mathCopyText?window.mathCopyText(answer):answer.innerText;
  if(text){
    var field=document.createElement('textarea'), focused=document.activeElement;
    field.value=text;
    field.style.cssText='position:fixed;left:-9999px;top:0';
    document.body.append(field);
    field.select();
    var copied=document.execCommand('copy');
    field.remove();
    if(focused){ focused.focus({preventScroll:true}); }
    var label=action.querySelector('.copy-reply-label');
    if(copied&&label){
      label.textContent='已复制';
      clearTimeout(action.copyFeedback);
      action.copyFeedback=setTimeout(function(){label.textContent='复制';},1600);
      return;
    }
    setNotice(copied?'已复制回复。':'复制失败，可选中回复后按 Ctrl + C。');
  }
}
document.addEventListener('click',function(event){
  var link=event.target.closest('.response a[href]');
  if(!link){ return; }
  event.preventDefault();
  if(link.protocol==='http:'||link.protocol==='https:'){ post({kind:'link',url:link.href}); }
});
window.setThinking=function(on){
  var button=document.querySelector('[data-action=thinking]');
  if(!button){ return; }
  button.setAttribute('aria-pressed', on?'true':'false');
  button.setAttribute('aria-label', on?'思考已开启':'思考已关闭');
  button.setAttribute('data-tip', on?'已开启思考：下一轮会请求并展示思考过程':'已关闭思考：下一轮不请求思考过程');
};
(function(){
  var layer=null, target=null, timer=0, frame=0;
  function layerNode(){
    if(layer){ return layer; }
    layer=document.createElement('div');
    layer.id='aitool-tip';
    layer.className='aitool-tip';
    layer.setAttribute('role','tooltip');
    layer.setAttribute('aria-hidden','true');
    var mark=document.createElement('span');
    mark.className='aitool-tip-mark';
    mark.setAttribute('aria-hidden','true');
    var text=document.createElement('span');
    text.className='aitool-tip-text';
    layer.append(mark,text);
    document.body.append(layer);
    return layer;
  }
  function place(){
    if(!target || !layer || !target.isConnected){ return; }
    var compact=window.innerHeight<100;
    layer.classList.toggle('is-compact',compact);
    var anchor=target.getBoundingClientRect(), pad=10, gap=9;
    var box=layer.getBoundingClientRect(), width=box.width, height=box.height;
    if(compact){
      var edge=8;
      layer.dataset.placement='center';
      layer.style.left=Math.round(Math.min(Math.max(edge, anchor.left+anchor.width/2-width/2), Math.max(edge, window.innerWidth-width-edge)))+'px';
      layer.style.top=Math.round(Math.max(4, Math.min(window.innerHeight-height-4, anchor.top+anchor.height/2-height/2)))+'px';
      return;
    }
    var left=Math.min(Math.max(pad, anchor.left+anchor.width/2-width/2), Math.max(pad, window.innerWidth-width-pad));
    var top=anchor.top-height-gap, placement='top';
    if(top<pad){
      top=anchor.bottom+gap;
      placement='bottom';
      if(top+height>window.innerHeight-pad){ top=Math.max(pad, window.innerHeight-height-pad); }
    }
    layer.dataset.placement=placement;
    layer.style.left=Math.round(left)+'px';
    layer.style.top=Math.round(top)+'px';
  }
  function paint(){
    if(!target || !target.isConnected || !target.dataset.tip){ hideNow(); return; }
    var node=layerNode();
    node.querySelector('.aitool-tip-text').textContent=target.dataset.tip;
    var compact=window.innerHeight<100;
    node.style.maxWidth=Math.min(360, Math.max(compact?120:180, window.innerWidth-(compact?16:20)))+'px';
    node.setAttribute('aria-hidden','false');
    node.classList.add('is-visible');
    place();
  }
  function hideNow(){
    clearTimeout(timer); timer=0;
    target=null;
    if(!layer){ return; }
    layer.classList.remove('is-visible');
    layer.setAttribute('aria-hidden','true');
  }
  function show(node, immediate){
    if(!node || !node.dataset.tip){ return; }
    if(target===node){
      if(layer && layer.classList.contains('is-visible')){ place(); }
      return;
    }
    hideNow();
    target=node;
    if(immediate){ paint(); }
    else { timer=setTimeout(function(){ timer=0; if(target===node){ paint(); } },260); }
  }
  function reposition(){
    if(!target || !layer || !layer.classList.contains('is-visible') || frame){ return; }
    frame=requestAnimationFrame(function(){ frame=0; if(target && layer.classList.contains('is-visible')){ place(); } });
  }
  function syncNode(node){
    var title=node.getAttribute('title');
    if(title!==null){
      if(title.trim()){ node.setAttribute('data-tip',title.trim()); }
      node.removeAttribute('title');
    }
    if(node.tagName==='IMG' && !node.hasAttribute('data-tip')){
      var alt=node.getAttribute('alt');
      if(alt && alt.trim()){ node.setAttribute('data-tip',alt.trim()); }
    }
  }
  function sync(root){
    if(!root){ return; }
    if(root.nodeType===1 && (root.hasAttribute('title') || (root.tagName==='IMG' && root.hasAttribute('alt')))){
      syncNode(root);
    }
    if(root.querySelectorAll){
      root.querySelectorAll('[title], img[alt]').forEach(syncNode);
    }
  }
  var observer=new MutationObserver(function(records){
    var relevant=false;
    for(var index=0; index<records.length && !relevant; index++){
      var record=records[index];
      if(record.type==='attributes'){
        var changed=record.target;
        if(changed && (changed.hasAttribute('title') || (changed.tagName==='IMG' && changed.hasAttribute('alt')))){ relevant=true; }
      }else{
        for(var next=0; next<record.addedNodes.length; next++){
          var added=record.addedNodes[next];
          if(added.nodeType!==1){ continue; }
          if(added.hasAttribute('title') || (added.tagName==='IMG' && added.hasAttribute('alt')) ||
             (added.querySelector && added.querySelector('[title], img[alt]'))){ relevant=true; break; }
        }
      }
    }
    if(!relevant){ return; }
    sync(document.body);
    if(!target){ return; }
    if(!target.isConnected || !target.dataset.tip){ hideNow(); return; }
    if(layer && layer.classList.contains('is-visible')){
      if(layer.querySelector('.aitool-tip-text').textContent!==target.dataset.tip){ paint(); }
      else { place(); }
    }
  });
  document.addEventListener('pointerover',function(event){
    var node=event.target.closest && event.target.closest('[data-tip]');
    if(node){ show(node,false); }
  });
  document.addEventListener('pointerout',function(event){
    var node=event.target.closest && event.target.closest('[data-tip]');
    if(!node || node!==target){ return; }
    var next=event.relatedTarget;
    if(next && node.contains(next)){ return; }
    hideNow();
  });
  document.addEventListener('pointerdown',hideNow,true);
  document.addEventListener('focusin',function(event){
    var node=event.target.closest && event.target.closest('[data-tip]');
    if(node && node.matches && node.matches(':focus-visible')){ show(node,true); }
  });
  document.addEventListener('focusout',function(event){
    var node=event.target.closest && event.target.closest('[data-tip]');
    if(node && node===target){ hideNow(); }
  });
  document.addEventListener('keydown',function(event){ if(event.key==='Escape'){ hideNow(); } });
  window.addEventListener('blur',hideNow);
  window.addEventListener('resize',reposition);
  document.addEventListener('scroll',reposition,true);
  if(document.body){
    sync(document.body);
    layerNode();
    observer.observe(document.body,{subtree:true,childList:true,attributes:true,attributeFilter:['title','alt']});
  }
})();
window.setPermission=function(value){
  var select=document.getElementById('tool-permission');
  if(select&&value){ select.value=value; }
  if(value){ permissionConfirmed=value; }
};
window.revertPermission=function(){
  var select=document.getElementById('tool-permission');
  if(select&&permissionConfirmed){ select.value=permissionConfirmed; }
};
"#;

const CHAT_SCRIPT: &str = r#"(function(){
  var content=document.getElementById('content');
  var feed=document.getElementById('feed');
  var history=document.getElementById('history');
  var filter=document.getElementById('find-history');
  var currentConversation=null;
  var deleteId=null;
  var deleteButton=document.querySelector('[data-action=confirm-delete]');
  var deleteDialog=document.getElementById('delete-dialog');
  var composeShell=document.querySelector('.compose-shell');
  bindComposer();
  // 左栏宽度：拖动右缘的分隔条调整，双击恢复默认；宽度记在本机 WebView 的 localStorage 里。
  var SIDEBAR_KEY='aitool.sidebar-width', SIDEBAR_MIN=180, SIDEBAR_MAX=520, SIDEBAR_ROOM=360;
  var resizer=document.getElementById('side-resizer');
  var appBody=document.querySelector('.app-body');
  function savedSidebarWidth(){
    try{ var value=parseFloat(localStorage.getItem(SIDEBAR_KEY)); return isFinite(value)?value:null; }
    catch(error){ return null; }
  }
  function sidebarLimit(){
    return Math.max(SIDEBAR_MIN,Math.min(SIDEBAR_MAX,appBody.clientWidth-SIDEBAR_ROOM));
  }
  function sidebarWidth(){
    var value=parseFloat(getComputedStyle(appBody).getPropertyValue('--sidebar-w'));
    return isFinite(value)?value:appBody.querySelector('.sidebar').getBoundingClientRect().width;
  }
  function setSidebarWidth(width,persist){
    var limit=sidebarLimit();
    var clamped=Math.max(SIDEBAR_MIN,Math.min(width,limit));
    appBody.style.setProperty('--sidebar-w',clamped+'px');
    resizer.setAttribute('aria-valuemax',String(Math.round(limit)));
    resizer.setAttribute('aria-valuenow',String(Math.round(clamped)));
    if(persist){ try{ localStorage.setItem(SIDEBAR_KEY,String(Math.round(clamped))); }catch(error){} }
  }
  function syncSidebarAria(){
    if(!resizer||!appBody){ return; }
    resizer.setAttribute('aria-valuemax',String(Math.round(sidebarLimit())));
    resizer.setAttribute('aria-valuenow',String(Math.round(sidebarWidth())));
  }
  if(resizer&&appBody){
    var savedWidth=savedSidebarWidth();
    if(savedWidth!==null){ setSidebarWidth(savedWidth,false); }
    syncSidebarAria();
    var sidebarDrag=null;
    resizer.addEventListener('pointerdown',function(event){
      if(event.button!==0){ return; }
      sidebarDrag={id:event.pointerId,x:event.clientX,width:sidebarWidth()};
      try{ resizer.setPointerCapture(event.pointerId); }catch(error){}
      resizer.classList.add('is-dragging');
      document.body.classList.add('is-resizing-sidebar');
      event.preventDefault();
    });
    resizer.addEventListener('pointermove',function(event){
      if(!sidebarDrag||event.pointerId!==sidebarDrag.id){ return; }
      setSidebarWidth(sidebarDrag.width+event.clientX-sidebarDrag.x,false);
    });
    function endSidebarDrag(event){
      if(!sidebarDrag||event.pointerId!==sidebarDrag.id){ return; }
      sidebarDrag=null;
      resizer.classList.remove('is-dragging');
      document.body.classList.remove('is-resizing-sidebar');
      try{ resizer.releasePointerCapture(event.pointerId); }catch(error){}
      try{ localStorage.setItem(SIDEBAR_KEY,String(Math.round(sidebarWidth()))); }catch(error){}
    }
    resizer.addEventListener('pointerup',endSidebarDrag);
    resizer.addEventListener('pointercancel',endSidebarDrag);
    resizer.addEventListener('dblclick',function(){
      try{ localStorage.removeItem(SIDEBAR_KEY); }catch(error){}
      appBody.style.removeProperty('--sidebar-w');
      syncSidebarAria();
    });
    resizer.addEventListener('keydown',function(event){
      var width=sidebarWidth(), step=event.shiftKey?64:16;
      if(event.key==='ArrowLeft'){ setSidebarWidth(width-step,true); event.preventDefault(); }
      else if(event.key==='ArrowRight'){ setSidebarWidth(width+step,true); event.preventDefault(); }
      else if(event.key==='Home'){ setSidebarWidth(SIDEBAR_MIN,true); event.preventDefault(); }
      else if(event.key==='End'){ setSidebarWidth(SIDEBAR_MAX,true); event.preventDefault(); }
    });
    window.addEventListener('resize',function(){
      var saved=savedSidebarWidth();
      if(saved!==null){ setSidebarWidth(saved,false); }
      syncSidebarAria();
    });
  }
  deleteDialog.querySelector('form').addEventListener('submit',function(event){
    if(event.submitter?.value==='delete'&&deleteId===currentConversation&&deleteId){
      post({kind:'delete-session',id:deleteId});
    }
  });
  deleteDialog.addEventListener('submit',function(){ window.snapshotDialog(deleteDialog); });
  deleteDialog.addEventListener('cancel',function(){ window.snapshotDialog(deleteDialog); });
  document.addEventListener('click',function(event){
    var item=event.target.closest('[data-history]');
    if(item){ post({kind:'open',id:item.getAttribute('data-history')}); return; }
    var action=event.target.closest('[data-action]');
    if(!action){ return; }
    var name=action.getAttribute('data-action');
    if(name==='thinking'){ post({kind:'thinking', on: action.getAttribute('aria-pressed')!=='true'}); return; }
    if(name==='approval-allow'||name==='approval-deny'){ post({kind:'approval', allow:name==='approval-allow', token:Number(action.getAttribute('data-token')||0)}); return; }
    if(name==='copy'){ copyReply(action,window.setNotice); return; }
    if(name==='context-summary-toggle'){
      var card=action.closest('.context-summary-card');
      var body=card&&card.querySelector('.context-summary-body');
      if(body){ var opening=body.hidden; body.hidden=!opening; action.setAttribute('aria-expanded',opening?'true':'false'); action.textContent=opening?'收起摘要':'查看摘要'; }
      return;
    }
    if(name==='confirm-delete'){
      if(currentConversation){
        deleteId=currentConversation;
        deleteDialog.showModal();
      }
      return;
    }
    post({kind:name});
  });
  function filterHistory(){
    var query=filter.value.trim().toLowerCase(), count=0;
    history.querySelectorAll('.history-section').forEach(function(group){
      var visible=0;
      group.querySelectorAll('[data-history]').forEach(function(row){
        row.hidden=!row.textContent.toLowerCase().includes(query);
        if(!row.hidden){ visible++; }
      });
      group.hidden=visible===0;
      count+=visible;
    });
    document.getElementById('history-empty').hidden=!query||count>0;
    history.querySelectorAll('.side-empty').forEach(function(empty){empty.hidden=!!query;});
  }
  filter.addEventListener('input',filterHistory);
  var moreNote=document.getElementById('history-more');
  var sentinel=document.getElementById('history-sentinel');
  var scroller=history.parentElement;
  var pendingMore=false, hasMore=true, loaded=history.querySelectorAll('[data-history]').length;
  var pendingOffset=null, historyEpoch=0;
  function loadMore(){
    if(pendingMore||!hasMore){return;}
    var offset=loaded;
    if(!offset){return;}
    pendingMore=true;
    pendingOffset=offset;
    post({kind:'history-more',offset:offset,limit:20,epoch:historyEpoch});
  }
  function observeMore(){
    if(!('IntersectionObserver' in window)||!sentinel){return;}
    if(!window.historyObserver){
      window.historyObserver=new IntersectionObserver(function(entries){
        entries.forEach(function(entry){ if(entry.isIntersecting){ loadMore(); } });
      },{root:scroller,rootMargin:'200px'});
    }
    window.historyObserver.disconnect();
    window.historyObserver.observe(sentinel);
  }
  function updateHistoryChrome(){
    moreNote.hidden=hasMore||!history.querySelector('[data-history]');
    sentinel.hidden=!hasMore;
  }
  function settleMore(more,resetLoaded){
    hasMore=more!==false;
    pendingMore=false;
    pendingOffset=null;
    if(resetLoaded){ loaded=history.querySelectorAll('[data-history]').length; }
    updateHistoryChrome();
  }
  function updateHistoryRow(row,next,group){
    ['title','aria-current','data-group'].forEach(function(name){
      var value=name==='data-group'?group:next.getAttribute(name);
      if(row.getAttribute(name)!==value){ row.setAttribute(name,value); }
    });
    var label=row.querySelector('span'), nextLabel=next.querySelector('span');
    if(label&&nextLabel&&label.textContent!==nextLabel.textContent){ label.textContent=nextLabel.textContent; }
  }
  function sectionFor(group){
    var section=history.querySelector('.history-section[data-group="'+group+'"]');
    if(section){return section;}
    section=document.createElement('div');
    section.className='history-section';
    section.setAttribute('data-group',group);
    var head=document.createElement('p');
    head.className='history-group';
    head.textContent=group==='today'?'今天':'更早';
    section.appendChild(head);
    if(group==='today'){ history.insertBefore(section,history.firstChild); }
    else { history.appendChild(section); }
    return section;
  }
  window.setHistory=function(html,more){
    historyEpoch+=1;
    var top=scroller.scrollTop;
    var template=document.createElement('template');
    template.innerHTML=html;
    var wanted=template.content;
    var nextRows=wanted.querySelectorAll('[data-history]');
    if(!nextRows.length){
      if(history.innerHTML!==html){ history.innerHTML=html; }
      filterHistory();
      settleMore(more,true);
      observeMore();
      return;
    }
    // 整表重写会让悬停失效、标题省略号换位置，还让当前项每轮重播入场动画——看起来就是列表不停在闪。
    // 按 data-history 复用已有的行，只改真的变了的属性和标题，只插新会话。
    var existing=new Map();
    history.querySelectorAll('[data-history]').forEach(function(row){ existing.set(row.getAttribute('data-history'),row); });
    history.querySelectorAll(':scope > .side-empty').forEach(function(node){ node.remove(); });
    var wantedIds=new Set();
    nextRows.forEach(function(row){ wantedIds.add(row.getAttribute('data-history')); });
    existing.forEach(function(row,id){ if(!wantedIds.has(id)){ row.remove(); } });
    var added=[];
    wanted.querySelectorAll('.history-section').forEach(function(section){
      var group=section.getAttribute('data-group');
      var target=sectionFor(group);
      var rows=[];
      section.querySelectorAll('[data-history]').forEach(function(next){
        var id=next.getAttribute('data-history');
        var row=existing.get(id);
        if(!row){
          row=next.cloneNode(true);
          existing.set(id,row);
          added.push(row);
        } else {
          updateHistoryRow(row,next,group);
        }
        rows.push(row);
      });
      // 从后往前对齐：已经在正确位置的行一律不碰，浏览器不会重置它的悬停状态。
      var anchor=null;
      for(var index=rows.length-1; index>=0; index--){
        var row=rows[index];
        if(row.parentNode!==target||row.nextElementSibling!==anchor){ target.insertBefore(row,anchor); }
        anchor=row;
      }
    });
    history.querySelectorAll('.history-section').forEach(function(section){
      if(!section.querySelector('[data-history]')){ section.remove(); }
    });
    filterHistory();
    scroller.scrollTop=top;
    settleMore(more,true);
    observeMore();
    added.filter(function(row){ return !row.hidden; }).slice(0,5).forEach(function(row,index){
      window.replayMotion(row,'is-arriving',index);
    });
  };
  window.appendHistory=function(html,more,offset,epoch){
    if(epoch!==historyEpoch){ return; }
    if(!pendingMore||offset!==pendingOffset){ return; }
    if(offset!==loaded){
      pendingMore=false;
      pendingOffset=null;
      if(hasMore){ observeMore(); }
      return;
    }
    var added=[];
    if(html){
      var template=document.createElement('template');
      template.innerHTML=html;
      var existing=new Set();
      history.querySelectorAll('[data-history]').forEach(function(row){ existing.add(row.getAttribute('data-history')); });
      template.content.querySelectorAll('[data-history]').forEach(function(row){
        var id=row.getAttribute('data-history');
        if(existing.has(id)){ row.remove(); return; }
        existing.add(id);
        var group=row.getAttribute('data-group')==='today'?'today':'earlier';
        sectionFor(group).appendChild(row);
        added.push(row);
      });
      filterHistory();
      added.filter(function(row){ return !row.hidden; }).slice(0,5).forEach(function(row,index){
        window.replayMotion(row,'is-arriving',index);
      });
    }
    loaded=history.querySelectorAll('[data-history]').length;
    if(!added.length){ more=false; }
    settleMore(more,false);
    if(hasMore){ observeMore(); }
  };
  window.refreshHistory=function(html,more){
    var template=document.createElement('template');
    template.innerHTML=html||'';
    var nextRows=template.content.querySelectorAll('[data-history]');
    if(!nextRows.length){
      if(!history.querySelectorAll('[data-history]').length){
        history.innerHTML=html||'';
        filterHistory();
        settleMore(false,true);
      }
      return;
    }
    history.querySelectorAll(':scope > .side-empty').forEach(function(node){ node.remove(); });
    var existing=new Map();
    history.querySelectorAll('[data-history]').forEach(function(row){ existing.set(row.getAttribute('data-history'),row); });
    var nextIds=new Set();
    var nextByGroup={today:[],earlier:[]};
    var added=[];
    nextRows.forEach(function(next){
      var id=next.getAttribute('data-history');
      var group=next.getAttribute('data-group')==='today'?'today':'earlier';
      var row=existing.get(id);
      if(!row){
        row=next.cloneNode(true);
        existing.set(id,row);
        added.push(row);
      } else {
        updateHistoryRow(row,next,group);
      }
      nextIds.add(id);
      nextByGroup[group].push(row);
    });
    ['today','earlier'].forEach(function(group){
      var firstRows=nextByGroup[group];
      var existingSection=history.querySelector('.history-section[data-group="'+group+'"]');
      if(!firstRows.length&&!existingSection){ return; }
      var target=sectionFor(group);
      var extras=[];
      target.querySelectorAll(':scope > [data-history]').forEach(function(row){
        if(!nextIds.has(row.getAttribute('data-history'))){ extras.push(row); }
      });
      var ordered=firstRows.concat(extras);
      var anchor=null;
      for(var index=ordered.length-1; index>=0; index--){
        var row=ordered[index];
        if(row.parentNode!==target||row.nextElementSibling!==anchor){ target.insertBefore(row,anchor); }
        anchor=row;
      }
    });
    history.querySelectorAll('.history-section').forEach(function(section){
      if(!section.querySelector('[data-history]')){ section.remove(); }
    });
    filterHistory();
    loaded=history.querySelectorAll('[data-history]').length;
    if(more!==false){ hasMore=true; }
    updateHistoryChrome();
    added.filter(function(row){ return !row.hidden; }).slice(0,5).forEach(function(row,index){
      window.replayMotion(row,'is-arriving',index);
    });
    if(!pendingMore&&hasMore){ observeMore(); }
  };
  window.setConversation=function(title,html,id){
    var switched=id!==currentConversation;
    var closing=feed.querySelector('.welcome');
    var closingRect=closing?closing.getBoundingClientRect():null;
    var before=composeShell.getBoundingClientRect();
    if(switched&&deleteDialog.open){
      window.snapshotDialog(deleteDialog);
      deleteDialog.close('cancel');
    }
    window.switchDraft(id);
    var heading=document.getElementById('title');
    var characters=Array.from(title);
    heading.textContent=characters.length>28?characters.slice(0,28).join('').trimEnd()+'…':title;
    heading.setAttribute('data-tip',title);
    deleteButton.hidden=!id;
    window.setNotice('');
    followUpdate(feed,content,html,true,id!==currentConversation);
    currentConversation=id;
    olderPending=false;
    olderMore=false;
    var after=composeShell.getBoundingClientRect();
    var motion=window.motionOK&&window.motionOK();
    if(closing&&closingRect&&motion){
      var welcome=closing.cloneNode(true);
      welcome.className='welcome welcome-ghost';
      welcome.setAttribute('aria-hidden','true');
      welcome.removeAttribute('id');
      welcome.style.left=closingRect.left+'px';
      welcome.style.top=closingRect.top+'px';
      welcome.style.width=closingRect.width+'px';
      document.querySelectorAll('.welcome-ghost').forEach(function(node){ node.remove(); });
      document.body.append(welcome);
      welcome.addEventListener('animationend',function(){ welcome.remove(); },{once:true});
      setTimeout(function(){ welcome.remove(); },600);
    }
    if(switched&&motion&&Math.abs(after.top-before.top)>2){
      document.querySelectorAll('.compose-shell-ghost').forEach(function(node){ node.remove(); });
      var ghost=composeShell.cloneNode(true);
      ghost.removeAttribute('id');
      ghost.querySelectorAll('[id]').forEach(function(node){ node.removeAttribute('id'); });
      ghost.className='compose-shell compose-shell-ghost';
      ghost.setAttribute('aria-hidden','true');
      ghost.setAttribute('inert','');
      ghost.inert=true;
      ghost.style.left=before.left+'px';
      ghost.style.top=before.top+'px';
      ghost.style.width=before.width+'px';
      ghost.style.setProperty('--dock-shift',(after.top-before.top)+'px');
      document.body.append(ghost);
      ghost.addEventListener('animationend',function(){ ghost.remove(); },{once:true});
      setTimeout(function(){ ghost.remove(); },800);
      window.replayMotion(composeShell,'is-docking');
    }
    if(switched&&!content.querySelector('.welcome')){
      Array.from(content.children).slice(-6).forEach(function(node,index){
        window.replayMotion(node,'is-switching',index);
      });
    }
  };
  window.setTranscript=function(html){ followUpdate(feed,content,html,false); };
  var olderPending=false, olderMore=false;
  window.setOlder=function(more){ olderMore=!!more; if(!olderMore){ olderPending=false; } };
  window.prependTranscript=function(html,more){
    var distance=content.scrollHeight-feed.scrollTop;
    var template=document.createElement('template');
    template.innerHTML=html;
    var added=Array.from(template.content.children);
    content.insertBefore(template.content,content.firstChild);
    window.rememberRuns(content);
    if(window.enhanceMath){ window.enhanceMath(content); }
    if(window.enhanceRich){ window.enhanceRich(content); }
    feed.scrollTop=content.scrollHeight-distance;
    added.slice(0,4).forEach(function(node,index){
      window.replayMotion(node,'is-prepending',index);
    });
    olderPending=false;
    olderMore=!!more;
  };
  feed.addEventListener('scroll',function(){
    if(feed.scrollTop<80&&olderMore&&!olderPending&&currentConversation){
      olderPending=true;
      post({kind:'older',id:currentConversation});
    }
  });
  window.setNotice=function(text){
    window.updateNotice(document.getElementById('hint'),text);
  };
  var modelSelect=document.getElementById('model-select'), modelState=null, modelOptions=[], modelRunning=false;
  window.setModelState=function(state){
    if(!modelSelect){ return; }
    modelState=state||null;
    modelOptions=[];
    modelSelect.textContent='';
    var models=(state&&Array.isArray(state.models))?state.models:[];
    if(!models.length){
      var placeholder=document.createElement('option');
      placeholder.value=''; placeholder.textContent='未配置模型'; placeholder.disabled=true; placeholder.selected=true;
      modelSelect.appendChild(placeholder);
      modelSelect.disabled=true;
      var emptyTip=(state&&state.hint)||'还没有可用的默认模型';
      modelSelect.title=emptyTip; modelSelect.setAttribute('aria-description',emptyTip);
      modelSelect.dataset.pinned='false';
      return;
    }
    var groups={}, order=[];
    models.forEach(function(model,index){
      var providerId=String(model.provider_id);
      if(!groups[providerId]){
        groups[providerId]=document.createElement('optgroup');
        groups[providerId].label=model.provider_name||'未命名供应商';
        order.push(providerId);
      }
      var option=document.createElement('option');
      option.value=String(index); option.textContent=model.label; option.title=model.label;
      groups[providerId].appendChild(option);
      modelOptions.push(model);
    });
    order.forEach(function(id){ modelSelect.appendChild(groups[id]); });
    var selectedIndex=-1;
    if(state&&state.selected){
      for(var i=0;i<modelOptions.length;i++){
        if(modelOptions[i].provider_id===state.selected.provider_id&&modelOptions[i].model_id===state.selected.model_id){ selectedIndex=i; break; }
      }
    }
    modelSelect.value=String(selectedIndex>=0?selectedIndex:0);
    var tip=(state&&state.hint)||'切换本会话使用的模型（下一轮生效）';
    modelSelect.title=tip; modelSelect.setAttribute('aria-description',tip);
    modelSelect.dataset.pinned=(state&&state.pinned)?'true':'false';
    modelSelect.disabled=modelRunning;
  };
  var baseSetRunning=window.setRunning;
  window.setRunning=function(value){
    if(baseSetRunning){ baseSetRunning(value); }
    var running=!!value;
    modelRunning=running;
    if(modelSelect){ modelSelect.disabled=running||!modelState||!modelState.models.length; }
  };
  if(modelSelect){
    modelSelect.addEventListener('change',function(){
      var choice=modelOptions[Number(modelSelect.value)];
      if(!choice){ return; }
      post({kind:'model',provider_id:choice.provider_id,model_id:choice.model_id});
    });
  }
  try{ window.setModelState(JSON.parse(document.getElementById('model-initial').textContent||'{}')); }catch(error){ window.setModelState(null); }
  document.getElementById('draft').focus();
})();"#;

/// 小窗的四种内容形态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelKind {
    Translate,
    Search,
    Explain,
    Quick,
}

impl PanelKind {
    pub fn entry(self) -> crate::vault::Entry {
        match self {
            Self::Translate => crate::vault::Entry::Translate,
            Self::Search => crate::vault::Entry::Search,
            Self::Explain => crate::vault::Entry::Explain,
            Self::Quick => crate::vault::Entry::Quick,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            PanelKind::Translate => "翻译",
            PanelKind::Search => "搜索",
            PanelKind::Explain => "解释",
            PanelKind::Quick => "快捷聊天",
        }
    }
}

/// 拼一个带图标的按钮：类名、动作用枚举值，文案与图标分开传。
fn button(label: &str, action: &str, icon_name: Option<&str>, class: &str) -> String {
    let icon = icon_name.map(icon).unwrap_or_default();
    format!(
        r#"<button class="btn {class}" type="button" data-action="{action}">{icon}<span>{label}</span></button>"#
    )
}

const LANGUAGES: &[&str] = &[
    "auto", "简体中文", "繁體中文", "English", "日本語", "한국어",
    "français", "Deutsch", "español", "русский",
];

pub fn language_label(language: &str) -> &str {
    match language {
        "auto" => "自动识别",
        "English" => "英语",
        "日本語" => "日语",
        "한국어" => "韩语",
        "français" => "法语",
        "Deutsch" => "德语",
        "español" => "西班牙语",
        "русский" => "俄语",
        custom => custom,
    }
}

fn language_options(selected: &str, automatic: &str) -> String {
    let custom = (!selected.is_empty() && !LANGUAGES.contains(&selected)).then_some(selected);
    LANGUAGES
        .iter()
        .copied()
        .chain(custom)
        .map(|value| format!(
            r#"<option value="{value}"{active}>{label}</option>"#,
            value = escape(value),
            label = escape(if value == "auto" { automatic } else { language_label(value) }),
            active = if value == selected { " selected" } else { "" }
        ))
        .collect()
}

/// 小窗数据。对话内容由会话渲染器提供。
pub struct PanelPage<'a> {
    pub kind: PanelKind,
    /// 翻译窗当前的目标语言。
    pub target: &'a str,
    pub pinned: bool,
    /// 对话内容（已渲染的 HTML），流式更新时整段替换 `#content`。
    pub conversation: &'a str,
}

/// 小窗：标题栏、会话消息、追问区和底栏。
#[cfg(test)]
pub fn panel_page(page: &PanelPage<'_>) -> String {
    panel_page_with_state(page, false, ToolPermission::Auto)
}

/// 小窗的思考按钮初始状态：新会话默认关闭，旧会话有记录时以会话为准。旧调用方按自动审批展示。
#[cfg(test)]
pub fn panel_page_with_thinking(page: &PanelPage<'_>, thinking: bool) -> String {
    panel_page_with_state(page, thinking, ToolPermission::Auto)
}

/// 小窗的思考按钮与审批方式初始状态由会话决定。
pub fn panel_page_with_state(page: &PanelPage<'_>, thinking: bool, permission: ToolPermission) -> String {
    let pinned = if page.pinned {
        "true"
    } else {
        "false"
    };
    let languages = if page.kind == PanelKind::Translate {
        format!(
            r#"<div class="languages"><label for="target">目标语言</label>{}</div>"#,
            select(r#"id="target""#, &language_options(page.target, "自动选择"))
        )
    } else {
        String::new()
    };
    let footer_state = if page.pinned {
        "已置顶 · Esc 或关闭按钮收起"
    } else {
        "未置顶 · 切走焦点即收起"
    };
    let inner = format!(
        r#"<article class="float panel-page" data-kind="{kind}">
  <div class="titlebar" id="titlebar">
    <div class="windowname">{mark}<span>{title}</span></div>
    <div class="controls">
      <button class="icon-btn" type="button" title="新对话" aria-label="新对话" data-action="new">{new}</button>
      <button class="icon-btn" type="button" title="固定窗口" aria-label="固定窗口" data-action="pin" aria-pressed="{pinned}">{pin}</button>
      <button class="icon-btn" type="button" title="关闭窗口" aria-label="关闭窗口" data-action="close">{close}</button>
    </div>
  </div>
  {languages}
  <div class="float-body" id="float-body">
    <div id="content">{conversation}</div>
  </div>
  {composer}
  <p class="panel-notice sub" id="panel-notice" role="status" hidden></p>
  <footer class="float-footer"><span class="sub" id="pin-state">{footer_state}</span>
    <button class="btn soft" type="button" data-action="continue">{open}<span>在完整窗口继续</span></button></footer>
</article>"#,
        kind = match page.kind {
            PanelKind::Quick => "quick",
            PanelKind::Search => "search",
            PanelKind::Translate => "translate",
            PanelKind::Explain => "result",
        },
        mark = match page.kind {
            PanelKind::Search => format!("<span class=\"window-kind-mark\">{}</span>", icon("find")),
            PanelKind::Translate => format!("<span class=\"window-kind-mark\">{}</span>", icon("language")),
            _ => mark().to_owned(),
        },
        title = page.kind.title(),
        new = icon("plus"),
        pin = icon("pin"),
        open = icon("open"),
        close = icon("close"),
        composer = match page.kind {
            PanelKind::Quick => composer("消息输入", "", thinking, permission),
            PanelKind::Search => composer("追问", "继续追问…", thinking, permission),
            _ => composer("追问", "", thinking, permission),
        },
        languages = languages,
        conversation = page.conversation,
        footer_state = footer_state,
    );
    shell(&inner, PANEL_SCRIPT)
}

const PANEL_SCRIPT: &str = r#"(function(){
  var pin=document.querySelector('[data-action=pin]');
  document.addEventListener('keydown',function(event){
    if(event.key!=='Escape'||event.isComposing||event.defaultPrevented||event.repeat){ return; }
    if(document.querySelector('.select-wrap > select[aria-expanded="true"]')){ return; }
    event.preventDefault();
    post({kind:'escape'});
  });
  var draft=document.getElementById('draft');
  var content=document.getElementById('content');
  var body=document.getElementById('float-body');
  bindComposer();
  document.getElementById('titlebar').addEventListener('mousedown',function(event){
    if(event.button!==0){ return; }
    if(event.target.closest('button')){ return; }
    post({kind:'drag'});
  });
  document.addEventListener('click',function(event){
    var action=event.target.closest('[data-action]');
    if(!action){ return; }
    var name=action.getAttribute('data-action');
    if(name==='copy'){ copyReply(action,window.setPanelNotice); return; }
    if(name==='thinking'){ post({kind:'thinking', on: action.getAttribute('aria-pressed')!=='true'}); return; }
    if(name==='approval-allow'||name==='approval-deny'){ post({kind:'approval', allow:name==='approval-allow', token:Number(action.getAttribute('data-token')||0)}); return; }
    if(name==='pin'){
      var pressed=action.getAttribute('aria-pressed')!=='true';
      window.setPinned(pressed);
      post({kind:'pin',on:pressed});
      return;
    }
    post({kind:name});
  });
  // 无边框窗口没有系统边框可抓：页面铺满客户区，最外圈几个像素自己当拖拽边。
  var EDGE=6,MIN_W=320,MIN_H=320;
  var sizing=null;
  function edgeAt(x,y){
    var w=window.innerWidth,h=window.innerHeight;
    var left=x<=EDGE,right=x>=w-EDGE,top=y<=EDGE,bottom=y>=h-EDGE;
    if(!left&&!right&&!top&&!bottom){ return null; }
    return {left:left,right:right,top:top,bottom:bottom};
  }
  function cursorFor(edge){
    if(!edge){ return ''; }
    if((edge.left&&edge.top)||(edge.right&&edge.bottom)){ return 'nwse-resize'; }
    if((edge.right&&edge.top)||(edge.left&&edge.bottom)){ return 'nesw-resize'; }
    if(edge.left||edge.right){ return 'ew-resize'; }
    return 'ns-resize';
  }
  document.addEventListener('pointermove',function(event){
    if(sizing){ return; }
    document.body.style.cursor=cursorFor(edgeAt(event.clientX,event.clientY));
  },true);
  document.addEventListener('pointerdown',function(event){
    if(event.button!==0){ return; }
    var edge=edgeAt(event.clientX,event.clientY);
    if(!edge){ return; }
    event.preventDefault();
    event.stopPropagation();
    sizing={edge:edge,x:event.screenX,y:event.screenY,w:window.innerWidth,h:window.innerHeight};
    document.body.style.cursor=cursorFor(edge);
    if(document.body.setPointerCapture){ document.body.setPointerCapture(event.pointerId); }
  },true);
  document.addEventListener('pointermove',function(event){
    if(!sizing){ return; }
    var edge=sizing.edge;
    var dx=event.screenX-sizing.x,dy=event.screenY-sizing.y;
    var width=sizing.w,height=sizing.h;
    if(edge.right){ width=Math.max(MIN_W,sizing.w+dx); }
    if(edge.bottom){ height=Math.max(MIN_H,sizing.h+dy); }
    if(edge.left){ width=Math.max(MIN_W,sizing.w-dx); }
    if(edge.top){ height=Math.max(MIN_H,sizing.h-dy); }
    post({kind:'resize',width:Math.round(width),height:Math.round(height),left:!!edge.left,top:!!edge.top});
  },true);
  document.addEventListener('pointerup',function(){
    if(!sizing){ return; }
    sizing=null;
    document.body.style.cursor='';
  },true);
  document.addEventListener('pointercancel',function(){
    if(!sizing){ return; }
    sizing=null;
    document.body.style.cursor='';
  },true);
  var target=document.getElementById('target');
  if(target){
    target.addEventListener('change',function(){
      post({kind:'target',value:this.value});
    });
  }
  window.setPanelNotice=function(text){
    window.updateNotice(document.getElementById('panel-notice'),text);
  };
  window.setAnswer=function(html,reveal){
    if(reveal==='translation'){
      followUpdate(body,content,html,false);
      content.querySelector('#current-answer')?.scrollIntoView({block:'nearest'});
    }else{
      followUpdate(body,content,html,reveal==='latest');
    }
  };
  window.setPinned=function(pinned){
    pin.setAttribute('aria-pressed',pinned?'true':'false');
    document.getElementById('pin-state').textContent=pinned?'已置顶 · Esc 或关闭按钮收起':'未置顶 · 切走焦点即收起';
  };
  body.scrollTop=body.scrollHeight;
  if(document.querySelector('.panel-page').dataset.kind==='quick'){ draft.focus({preventScroll:true}); }
})();"#;

/// 划词工具条：星标、翻译、搜索、解释、关闭。
///
/// 原型里它是一条浮在文档上的圆角条；这里的窗口无边框、大小正合这条，
/// 圆角由窗口区域裁出来，页面只负责里面的内容。
pub fn toolbar_page(search_enabled: bool) -> String {
    let inner = format!(
        r#"<div class="selection-bar" aria-label="选区操作">{}{}{}{}<button class="icon-btn" type="button" data-action="hide" aria-label="关闭浮条" title="关闭浮条">{}</button></div>"#,
        mark(),
        button("翻译", "translate", Some("language"), ""),
        format!(r#"<button class="btn" type="button" data-action="search"{disabled} aria-label="联网搜索" title="{title}">{}<span>搜索</span></button>"#,
            icon("find"),
            disabled = if search_enabled { "" } else { " disabled" },
            title = if search_enabled { "联网搜索" } else { "请在设置中填写 Tavily API Key" }),
        button("解释", "explain", Some("book"), ""),
        icon("close"),
    );
    shell(&inner, TOOLBAR_SCRIPT)
}

const TOOLBAR_SCRIPT: &str = r#"(function(){
  window.setSearchAvailable=function(available){
    var search=document.querySelector('[data-action=search]');
    search.disabled=!available;
    search.setAttribute('data-tip',available?'联网搜索':'请在设置中填写 Tavily API Key');
  };
  document.addEventListener('keydown',function(event){
    if(event.key!=='Escape'){ return; }
    event.preventDefault();
		aitoolIpc.postMessage(JSON.stringify({kind:'bar',action:'hide'}));
  });
  document.addEventListener('click',function(event){
    var action=event.target.closest('[data-action]');
    if(!action){ return; }
		aitoolIpc.postMessage(JSON.stringify({kind:'bar',action:action.getAttribute('data-action')}));
  });
})();"#;

/// 设置页的数据。模型供应商字段来自 `settings::Settings`。
pub struct SettingsPage<'a> {
    pub providers: &'a [Provider],
    pub default_model: Option<&'a ModelRef>,
    pub page_token: u64,
    pub language: &'a str,
    pub source_language: &'a str,
    pub quick_hotkey: &'a str,
    /// 关闭小窗后还能续上同一入口的时长，单位分钟。
    pub restore_minutes: u32,
    pub launch_at_login: bool,
    pub active_hotkey: Option<&'a str>,
    pub tavily_api_key: &'a str,
    /// 外观模式：`light` / `dark` / `system`。
    pub theme: &'a str,
    pub webdav_state: &'a str,
    pub update_state: &'a str,
    /// 页面打开时显示的状态提示（例如保存成功）。
    pub status: &'a str,
    pub memories: &'a [crate::memory::Memory],
    pub memory_error: &'a str,
    /// 语义检索状态行文案（`memory_semantic::status_text()` 的输出，渲染时转义）。
    pub memory_semantic: &'a str,
}

fn permission_options(current: ToolPermission) -> String {
    [
        ("ask", "用户审批", ToolPermission::Ask),
        ("auto", "自动审批", ToolPermission::Auto),
        ("full", "完全控制", ToolPermission::Full),
    ]
    .iter()
    .map(|(value, label, permission)| format!(
        r#"<option value="{value}"{active}>{label}</option>"#,
        active = if *permission == current { " selected" } else { "" }
    ))
    .collect()
}

fn provider_draft_json(
    providers: &[Provider],
    default_model: Option<&ModelRef>,
    page_token: u64,
) -> String {
    let payload = serde_json::json!({
        "page_token": page_token,
        "providers": providers.iter().map(|provider| serde_json::json!({
            "id": provider.id,
            "name": provider.name,
            "endpoint": provider.endpoint,
            "api_key": provider.api_key,
            "created_at": provider.created_at,
            "models": provider.models.iter().map(|model| serde_json::json!({
                "id": model.id,
                "added_at": model.added_at,
                "context_window": model.context_window,
                "soft_input_budget": model.soft_input_budget,
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "default_model": default_model.map(|selection| serde_json::json!({
            "provider_id": selection.provider_id,
            "model_id": selection.model_id,
        })),
    });
    payload
        .to_string()
        .replace('&', "\\u0026")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
}

/// 设置页。常规选项共用保存栏，同步和更新各自提供操作入口。
pub fn settings_page(page: &SettingsPage<'_>) -> String {
    let nav = [
        ("model", "模型与搜索", "gear"),
        ("language", "翻译", "language"),
        ("appearance", "外观", "appearance"),
        ("keys", "快捷键与窗口", "keyboard"),
        ("memory", "记忆", "bulb"),
        ("sync", "WebDAV 同步", "sync"),
        ("update", "更新", "download"),
    ]
    .iter()
    .enumerate()
    .map(|(index, (key, label, name))| {
        format!(
            r#"<button class="side-row" type="button" data-setting="{key}" aria-current="{current}">{icon}<span>{label}</span></button>"#,
            current = if index == 0 { "true" } else { "false" },
            icon = icon(name)
        )
    })
    .collect::<String>();

    let probe = |key, label| format!(
        r#"<div class="probe-row"><button class="btn line-btn" type="button" data-action="probe" data-probe="{key}">{}{label}</button><span class="status" data-probe-status="{key}" role="status"></span></div>"#,
        icon("sync")
    );
    let initial = provider_draft_json(page.providers, page.default_model, page.page_token);
    let model_section = format!(
        r#"<section class="settings-section"><h2>默认模型</h2>
  <label class="field"><div>默认模型<small>快捷功能（翻译、搜索、解释等）使用默认模型；对话中的模型下拉可以为单个会话切换模型。</small></div>
    <div>{default_select}</div></label>
  <div class="settings-info">{model_probe}{vision_probe}</div>
</section>
<section class="settings-section"><h2>模型供应商</h2>
  <div class="field"><div>供应商<small>添加 OpenAI 兼容的端点，拉取模型列表后勾选要启用的模型。</small></div>
    <div class="probe-row"><button class="btn soft" type="button" data-action="provider-add">{add_icon}添加供应商</button></div></div>
  <script type="application/json" id="providers-initial">{initial}</script>
</section>
<div id="provider-cards"></div>
<section class="settings-section"><h2>联网搜索</h2>
  <label class="field"><div>Tavily API Key<small>启用搜索后，查询会交给 Tavily MCP。</small></div>
    <div><input data-field="tavily_api_key" type="password" value="{tavily_key}" spellcheck="false"></div></label>
  <div class="settings-info">{search_probe}</div>
</section>"#,
        default_select = select(r#"id="default-model" aria-label="默认模型""#, ""),
        add_icon = icon("plus"),
        model_probe = probe("model", "检测模型连通性"),
        vision_probe = probe("vision", "检测多模态（图片）"),
        search_probe = probe("search", "检测搜索连通性"),
        tavily_key = escape(page.tavily_api_key),
    );

    let language_section = format!(
        r#"<section class="settings-section"><h2>默认翻译语言</h2>
  <label class="field"><div>源语言</div><div>{source}</div></label>
  <label class="field"><div>目标语言<small>自动模式下，中文译成英文，其他语言译成中文。</small></div><div>
    {target}</div></label>
</section>"#,
        source = select(r#"data-field="source_language""#, &language_options(page.source_language, "自动检测")),
        target = select(r#"data-field="language""#, &language_options(page.language, "自动选择")),
    );

    let active = page.active_hotkey.unwrap_or("未注册");
    let theme = crate::theme::Preference::parse(page.theme);
    let theme_options = [("light", "浅色"), ("dark", "深色"), ("system", "跟随系统")]
        .iter()
        .map(|(value, label)| format!(
            r#"<option value="{value}"{active}>{label}</option>"#,
            active = if crate::theme::Preference::parse(value) == theme { " selected" } else { "" }
        ))
        .collect::<String>();
    let appearance_section = format!(
        r#"<section class="settings-section"><h2>深色模式</h2>
  <label class="field"><div>外观<small>选「跟随系统」时随 Windows 的浅色或深色偏好切换。</small></div><div>{theme}</div></label>
</section>"#,
        theme = select(r#"data-field="theme""#, &theme_options),
    );
    let keys_section = format!(r#"<section class="settings-section"><h2>全局快捷键</h2>
  <label class="field"><div>快捷聊天<small id="active-hotkey">当前生效：{active}</small>
    <small id="shortcut-help">点击框后按下组合键，注册成功即生效。</small></div>
    <div><input data-field="quick_hotkey" value="{configured}" readonly aria-describedby="shortcut-help"></div></label>
</section>
<section class="settings-section"><h2>浮窗</h2>
  <label class="field"><div>恢复最近会话<small>关闭小窗后，同类小窗在这段时间内再打开会续上原会话；0 表示每次都开新会话，换一种小窗也总是开新会话。单位：分钟。</small></div>
    <div><input type="number" data-field="restore_minutes" min="0" max="{max_minutes}" step="1" value="{minutes}"></div></label>
  <p class="settings-info">小窗打开时默认置顶，任何状态都保持在最前。置顶时用 Esc 或关闭按钮收起；取消置顶后，切走焦点也会收起。</p>
</section>
<section class="settings-section"><h2>启动</h2>
  <label class="field"><div>开机自启<small>登录 Windows 后自动启动，只驻留托盘，不弹出窗口。</small></div>
    <div><span class="check-wrap switch-wrap"><input type="checkbox" role="switch" data-field="launch_at_login"{login_checked}>{check}</span></div></label>
</section>"#, active = escape(active), configured = escape(page.quick_hotkey),
        minutes = page.restore_minutes, max_minutes = u32::MAX,
        login_checked = if page.launch_at_login { " checked" } else { "" },
        check = icon("check"));

    let sync_section = format!(r#"<section class="settings-section"><h2>WebDAV 连接</h2>
  <label class="field"><div>地址<small>填写目录地址：设置存在其中的 settings.json，会话存在同目录的 vault 下。</small></div><div><input id="dav-url" type="url" placeholder="https://dav.example.com/AI-Tool/"></div></label>
  <label class="field"><div>账号</div><div><input id="dav-user" autocomplete="username"></div></label>
  <label class="field"><div>密码<small id="dav-password-status"></small></div><div><input id="dav-password" type="password" autocomplete="new-password"></div></label>
  <label class="field"><div>清除已保存密码</div><div>{clear}</div></label>
  <label class="field"><div>自动同步</div><div>{enabled}</div></label>
  <div class="settings-info">{connection_probe}</div>
  <p class="settings-info">同步包含会话与附件。模型和 Tavily API Key 随设置以明文写入远端 JSON。WebDAV 密码保存在本机。</p>
</section>
<section class="settings-section" id="dav-conflict-section" hidden><h2>待处理冲突</h2>
  <div id="dav-conflicts"></div>
  <div class="settings-info"><button class="btn solid" type="button" data-action="webdav-resolve" disabled>应用已选值</button></div>
</section>
<div class="sync-actions">
  <span class="status" id="dav-status" role="status">尚未同步。</span>
  <button class="btn line-btn" type="button" data-action="webdav-now" disabled>立即同步</button>
  <button class="btn solid" type="button" data-action="webdav-save">保存连接</button>
</div>
<script type="application/json" id="dav-initial">{}</script>"#,
        page.webdav_state.replace('<', "\\u003c").replace('>', "\\u003e"),
        clear = checkbox("dav-clear"),
        enabled = checkbox("dav-enabled"),
        connection_probe = probe("dav", "检测 WebDAV 连通性"),
    );

    let update_section = format!(r#"<section class="settings-section"><h2>软件更新</h2>
  <div class="field"><div>当前版本</div><div class="update-version" id="update-version"></div></div>
  <div class="field" id="update-latest-row" hidden><div>最新版本</div><div class="update-version" id="update-latest"></div></div>
  <label class="field" for="update-auto"><div>自动检测更新<small id="update-auto-help">发现新版本时提示你确认安装。</small></div>
    <div><span class="check-wrap switch-wrap"><input id="update-auto" type="checkbox" role="switch" aria-describedby="update-auto-help">{check}</span></div></label>
</section>
<div class="sync-actions update-actions">
  <p class="status" id="update-status" role="status"></p>
  <button class="btn line-btn" type="button" data-action="update-check">{sync}检测更新</button>
  <button class="btn solid" type="button" data-action="update-review" hidden>{download}安装更新</button>
</div>
<div class="update-progress" id="update-progress" hidden>
  <progress id="update-meter" max="100" aria-label="更新下载进度"></progress><span id="update-percent" aria-hidden="true"></span>
</div>
<script type="application/json" id="update-initial">{state}</script>"#,
        check = icon("check"),
        sync = icon("sync"),
        download = icon("download"),
        state = page.update_state.replace('<', "\\u003c").replace('>', "\\u003e"),
    );

    let memory_section = memory_section(page);
    let inner = format!(
        r#"<article class="settings-page">
  <div class="settings-grid">
    <nav class="settings-nav" aria-label="设置类别">
      <button class="side-row back" type="button" data-action="chat">{back}<span>返回会话</span></button>
      {nav}
    </nav>
    <section class="preferences">
      <div class="preferences-scroll">
        <div class="preferences-content">
          <h1 id="settings-title">模型与搜索</h1>
          <div data-page="model">{model_section}</div>
          <div data-page="language" hidden>{language_section}</div>
          <div data-page="appearance" hidden>{appearance_section}</div>
          <div data-page="keys" hidden>{keys_section}</div>
          <div data-page="memory" data-memory-error="{memory_error}" hidden>{memory_section}</div>
          <div data-page="sync" hidden>{sync_section}</div>
          <div data-page="update" hidden>{update_section}</div>
        </div>
      </div>
      <footer class="settings-footer">
        <div class="prefs-footer">
          <span class="status" id="settings-status" role="status">{status}</span>
          <button class="btn solid" type="button" data-action="save">保存设置</button>
        </div>
      </footer>
    </section>
  </div>
  <dialog class="confirm-dialog" id="provider-delete-dialog" aria-labelledby="provider-delete-title" aria-describedby="provider-delete-detail">
    <form method="dialog">
      <h2 id="provider-delete-title">删除供应商？</h2>
      <p id="provider-delete-detail"></p>
      <div class="confirm-actions">
        <button class="btn line-btn" type="submit" value="cancel" autofocus>取消</button>
        <button class="btn destructive" type="submit" value="delete">删除供应商</button>
      </div>
    </form>
  </dialog>
  <dialog class="confirm-dialog" id="update-dialog" aria-labelledby="update-title" aria-describedby="update-detail">
    <form method="dialog">
      <h2 id="update-title">安装更新？</h2>
      <p id="update-detail"></p>
      <div class="confirm-actions">
        <button class="btn line-btn" type="submit" value="dismiss" autofocus>稍后</button>
        <button class="btn solid" type="submit" value="install">下载并安装</button>
      </div>
    </form>
  </dialog>
  <dialog class="confirm-dialog model-picker" id="model-picker" aria-labelledby="picker-title">
    <div class="model-picker-head">
      <div class="model-picker-heading">
        <h2 id="picker-title">选择模型</h2>
        <p id="picker-context"></p>
      </div>
      <button class="btn subtle model-picker-close" id="picker-close" type="button" aria-label="关闭">×</button>
    </div>
    <label class="field model-picker-search"><div>搜索模型</div><div><input id="picker-search" type="search" placeholder="按模型名称筛选…" autocomplete="off" spellcheck="false"></div></label>
    <div class="model-picker-list" id="picker-list"></div>
    <p class="model-picker-empty" id="picker-empty" hidden>没有匹配的模型。</p>
    <div class="model-picker-foot">
      <span class="status" id="picker-count" role="status"></span>
      <div class="model-picker-actions">
        <button class="btn line-btn" id="picker-all" type="button">全选</button>
        <button class="btn line-btn" id="picker-invert" type="button">反选</button>
        <button class="btn line-btn" id="picker-cancel" type="button">取消</button>
        <button class="btn solid" id="picker-add" type="button" disabled>添加</button>
      </div>
    </div>
  </dialog>
  <dialog class="confirm-dialog" id="memory-dialog" aria-labelledby="memory-title" aria-describedby="memory-detail">
    <form method="dialog">
      <h2 id="memory-title"></h2>
      <p id="memory-detail"></p>
      <div class="confirm-actions">
        <button class="btn line-btn" type="submit" value="cancel" autofocus>取消</button>
        <button class="btn destructive" id="memory-confirm" type="submit" value="confirm">删除</button>
      </div>
    </form>
  </dialog>
</article>"#,
        back = icon("back"),
        nav = nav,
        model_section = model_section,
        language_section = language_section,
        appearance_section = appearance_section,
        keys_section = keys_section,
        memory_section = memory_section,
        memory_error = escape(page.memory_error),
        sync_section = sync_section,
        update_section = update_section,
        status = escape(page.status),
    );
    shell(&inner, &format!("{SETTINGS_SCRIPT}\n{MEMORY_SCRIPT}"))
}

const SETTINGS_SCRIPT: &str = r#"(function(){
var titles={model:'模型与搜索',language:'翻译',appearance:'外观',keys:'快捷键与窗口',sync:'WebDAV 同步',update:'更新',memory:'记忆'};
  var current='model', statuses=Object.create(null);
  var footer=document.querySelector('.settings-footer');
  var status=document.getElementById('settings-status');
  var syncRows=document.getElementById('dav-conflicts');
  var resolve=document.querySelector('[data-action=webdav-resolve]');
  var webdavRunning=false;
  var fields=Array.from(document.querySelectorAll('[data-field]'));
  function fieldValue(node){ return node.type==='checkbox'?node.checked:node.value; }
  var baselines=new Map(fields.map(function(node){ return [node,fieldValue(node)]; }));
  window.applySettingsFields=function(values,active){
    fields.forEach(function(node){
      var value=values[node.dataset.field];
      if(node.type==='number'&&typeof value==='number'){ value=String(value); }
      if(typeof value!==typeof baselines.get(node)){ return; }
      if(fieldValue(node)===baselines.get(node)){
        if(node.type==='checkbox'){ node.checked=value; } else { node.value=value; }
      }
      baselines.set(node,value);
    });
    document.getElementById('active-hotkey').textContent=active?'当前生效：'+active:'未注册快捷键';
  };
  var shortcut=document.querySelector('[data-field=quick_hotkey]');
  var shortcutPending=false;
  shortcut.addEventListener('focus',function(){
    post({kind:'capture-shortcut',active:true});
    window.setStatus('keys','','请按下新的组合键。');
  });
  shortcut.addEventListener('blur',function(){ post({kind:'capture-shortcut',active:false}); });
  shortcut.addEventListener('keydown',function(event){
    if(event.key==='Tab'){ return; }
    event.preventDefault();
    event.stopPropagation();
    if(event.key==='Escape'){ shortcut.blur(); return; }
    if(event.repeat||event.isComposing||shortcutPending||['Control','Alt','Shift','Meta'].includes(event.key)){ return; }
    var key=/^[a-z0-9]$|^F(?:[1-9]|10|11)$/i.test(event.key)?event.key.toUpperCase():
      /^Digit[0-9]$/.test(event.code)?event.code.slice(-1):'';
    if(!key||event.metaKey||event.getModifierState('AltGraph')||!(event.ctrlKey||event.altKey)){
      window.setStatus('keys','error','使用 Ctrl 或 Alt 搭配字母、数字或 F1–F11。');
      return;
    }
    var parts=[];
    if(event.ctrlKey){ parts.push('Ctrl'); }
    if(event.altKey){ parts.push('Alt'); }
    if(event.shiftKey){ parts.push('Shift'); }
    parts.push(key);
    shortcutPending=true;
    post({kind:'set-shortcut',quick_hotkey:parts.join('+')});
  });
  window.finishHotkeyCapture=function(){ shortcutPending=false; };
  function dav(id){ return document.getElementById('dav-'+id); }
  function updateResolution(){
    resolve.disabled=webdavRunning||!syncRows.querySelector('input:checked');
  }
  function selectedChoices(){
    var choices=Object.create(null);
    syncRows.querySelectorAll('fieldset').forEach(function(row){
      var checked=row.querySelector('input:checked');
      if(checked){ choices[row.dataset.path]=checked.value; }
    });
    return choices;
  }
  syncRows.addEventListener('change',updateResolution);
  window.setWebDavState=function(state){
    webdavRunning=!!state.running;
    if(state.configure){
      dav('url').value=(state.url||'').replace(/settings\.json$/,'');
      dav('user').value=state.username||'';
      dav('password').value='';
      dav('enabled').checked=!!state.enabled;
      dav('clear').checked=false;
      dav('password-status').textContent=state.hasPassword?'已保存。留空保留原密码。':'可在此处填写连接密码。';
    }
    dav('status').textContent=state.status||'';
    document.querySelector('[data-action=webdav-save]').disabled=webdavRunning;
    document.querySelector('[data-action=webdav-now]').disabled=webdavRunning||!state.url;
    var previousChoices=selectedChoices();
    syncRows.textContent='';
    var conflicts=state.conflicts||[];
    dav('conflict-section').hidden=!conflicts.length;
    conflicts.forEach(function(conflict,index){
      var row=document.createElement('fieldset'), label=document.createElement('legend');
      row.className='sync-conflict';
      row.dataset.path=conflict.path;
      label.textContent=conflict.label;
      row.append(label);
      [['local','保留本机',conflict.local],['remote','使用远端',conflict.remote]].forEach(function(choice){
        var option=document.createElement('label'), radio=document.createElement('input'), text=document.createElement('span');
        radio.type='radio';
        radio.name='sync-choice-'+index;
        radio.value=choice[0];
        radio.disabled=webdavRunning;
        if(previousChoices[conflict.path]===choice[0]){ radio.checked=true; }
        text.textContent=choice[1]+' · '+choice[2];
        option.append(radio,text);
        row.append(option);
      });
      syncRows.append(row);
    });
    updateResolution();
  };
  window.setWebDavState(JSON.parse(dav('initial').textContent||'{}'));
  function showStatus(){
    var value=statuses[current]||['',''];
    var changed=status.textContent!==value[1];
    status.className='status '+value[0];
    status.textContent=value[1];
    if(changed&&value[1]){ window.replayMotion(status,'is-arriving'); }
  }
  function activate(key){
    current=key;
    document.querySelectorAll('[data-setting]').forEach(function(button){
      button.setAttribute('aria-current',button.dataset.setting===key?'true':'false');
    });
    document.querySelectorAll('[data-page]').forEach(function(page){page.hidden=page.dataset.page!==key;});
    var page=document.querySelector('[data-page="'+key+'"]');
    if(page){ window.replayMotion(page,'is-page-arriving'); }
    document.getElementById('settings-title').textContent=titles[key];
    document.querySelector('.preferences-scroll').scrollTop=0;
    footer.hidden=key==='sync'||key==='update'||key==='memory';
    if(key==='memory'){ post({kind:'memory-refresh'}); }
    showStatus();
  }
  function updateNode(id){ return document.getElementById('update-'+id); }
  var updateAuto=updateNode('auto');
  var updateCheck=document.querySelector('[data-action=update-check]');
  var updateReview=document.querySelector('[data-action=update-review]');
  var updateDialog=updateNode('dialog');
  var updateMeter=updateNode('meter');
  var updateLatest='', handledPrompt=null, installRequested=false;
  var updateMessages={idle:'可手动检测新版本。',checking:'正在检测更新…',current:'当前已是最新版本。',
    available:'有新版本可安装。',downloading:'正在下载更新…',installing:'正在安装更新…',error:'更新未完成。'};
  window.openUpdatePage=function(){
    if(current!=='update'){ activate('update'); }
  };
  function showUpdateDialog(){
    if(updateReview.hidden||updateReview.disabled||updateDialog.open){ return; }
    updateReview.focus();
    updateDialog.showModal();
  }
  window.setUpdateState=function(state){
    var phase=state.phase||'idle', version=state.version||'—';
    updateLatest=state.latest||'';
    updateNode('version').textContent=version;
    updateNode('latest').textContent=updateLatest;
    updateNode('latest-row').hidden=!updateLatest||updateLatest===version;
    updateAuto.checked=!!state.automatic;
    var available=phase==='available';
    if(!available){ installRequested=false; }
    updateCheck.disabled=installRequested||['checking','downloading','installing'].includes(phase);
    updateReview.hidden=!available;
    updateReview.disabled=installRequested;
    var feedback=updateNode('status');
    feedback.className='status'+(phase==='error'?' error':phase==='current'?' ok':'');
    var message=state.message||updateMessages[phase]||updateMessages.idle;
    if(feedback.textContent!==message){
      feedback.textContent=message;
      window.replayMotion(feedback,'is-arriving');
    }
    var downloading=phase==='downloading';
    updateNode('progress').hidden=!downloading;
    var percent=Number.isInteger(state.progress)?Math.max(0,Math.min(100,state.progress)):null;
    if(percent===null){ updateMeter.removeAttribute('value'); } else { updateMeter.value=percent; }
    updateNode('percent').textContent=percent===null?'':percent+'%';
    updateNode('detail').textContent=(updateLatest?'将下载并安装 '+updateLatest+'。':'将下载并安装新版本。')+'安装时应用将退出并重新启动。';
    if(!state.prompt){ handledPrompt=null; }
    if(updateReview.hidden){
      if(updateDialog.open){ closeUpdateDialog(); }
    }else if(state.prompt&&handledPrompt!==updateLatest){
      window.openUpdatePage();
      showUpdateDialog();
    }
  };
  updateAuto.addEventListener('change',function(){ post({kind:'update-auto',enabled:updateAuto.checked}); });
  function closeUpdateDialog(){
    if(!updateDialog.open){ return; }
    window.snapshotDialog(updateDialog);
    updateDialog.close();
  }
  function finishUpdateDialog(install){
    if(!updateDialog.open){ return; }
    handledPrompt=updateLatest;
    if(install){
      installRequested=true;
      updateReview.disabled=true;
      updateCheck.disabled=true;
    }
    closeUpdateDialog();
    post({kind:install?'update-install':'update-dismiss'});
  }
  updateDialog.querySelector('form').addEventListener('submit',function(event){
    event.preventDefault();
    finishUpdateDialog(event.submitter?.value==='install');
  });
  updateDialog.addEventListener('cancel',function(event){
    event.preventDefault();
    finishUpdateDialog(false);
  });
  window.setUpdateState(JSON.parse(updateNode('initial').textContent||'{}'));
  document.addEventListener('click',function(event){
    var nav=event.target.closest('[data-setting]');
    if(nav){ activate(nav.getAttribute('data-setting')); return; }
    var action=event.target.closest('[data-action]');
    if(!action){ return; }
    var name=action.getAttribute('data-action');
    if(name==='memory-delete'||name==='memory-clear'){ return; }
    if(action.closest('#provider-cards')||name==='provider-add'){ return; }
    if(name==='update-check'){
      updateCheck.disabled=true;
      post({kind:'update-check'});
      return;
    }
    if(name==='update-review'){ showUpdateDialog(); return; }
    if(name==='probe'&&action.dataset.probe==='dav'){
      post({kind:'probe',probe:'dav',url:dav('url').value,username:dav('user').value,
        password:dav('password').value,clear_password:dav('clear').checked});
      return;
    }
    if(name==='webdav-save'){
      post({kind:name,url:dav('url').value.trim(),username:dav('user').value.trim(),
        password:dav('clear').checked?'':dav('password').value||null,enabled:dav('enabled').checked});
      return;
    }
    if(name==='webdav-resolve'){
      post({kind:name,choices:selectedChoices()});
      return;
    }
    if(name==='webdav-now'){
      post({kind:name,choices:selectedChoices()});
      return;
    }
    if(name==='save'||name==='probe'){
      var fields={kind:name,page:current};
      if(name==='probe'){ fields.probe=action.dataset.probe; }
      if(current==='model'&&(name==='save'||action.dataset.probe==='model'||action.dataset.probe==='vision')){
        var payload=providerPayload();
        fields.providers=payload.providers;
        fields.default_model=payload.default_model;
        fields.tavily_api_key=((document.querySelector('[data-field=tavily_api_key]')||{}).value||'').trim();
      }
      document.querySelectorAll('[data-page='+current+'] [data-field]').forEach(function(node){
        if(node===shortcut){ return; }
        var value=fieldValue(node);
        fields[node.dataset.field]=typeof value==='string'?value.trim():value;
      });
      post(fields);
      return;
    }
    post({kind:name});
  });
  window.setStatus=function(page,tone,text){
    statuses[page]=[tone,text];
    showStatus();
  };
  window.setProbeStatus=function(probe,tone,text){
    var button=document.querySelector('[data-probe='+probe+']');
    var result=document.querySelector('[data-probe-status='+probe+']');
    if(!button||!result){ return; }
    button.disabled=tone==='wait';
    var changed=result.textContent!==text;
    result.className='status '+tone;
    result.textContent=text;
    if(changed&&text){ window.replayMotion(result,'is-arriving'); }
  };
  window.setHotkey=function(key){
    shortcutPending=false;
    shortcut.value=key;
    shortcut.blur();
    baselines.set(shortcut,key);
    var active=document.getElementById('active-hotkey');
    var text='当前生效：'+key;
    if(active.textContent!==text){
      active.textContent=text;
      window.replayMotion(active,'is-arriving');
    }
  };

  // ---- 模型供应商与默认模型 ----
  var draft={providers:[],default_model:null};
  var providerBaseline='', providerPageToken=0, providerInitialToken=0, providerSeq=0;
  var pendingFetches=Object.create(null), revealed=Object.create(null), defaultOptions=[];
  var editing=Object.create(null), picker=null;
  var pickerDialog=document.getElementById('model-picker');
  var providerDeleteDialog=document.getElementById('provider-delete-dialog');
  var providerDeleteDetail=document.getElementById('provider-delete-detail');
  var pendingProviderDelete=null;
  var pickerTitle=document.getElementById('picker-title');
  var pickerContext=document.getElementById('picker-context');
  var pickerSearch=document.getElementById('picker-search');
  var pickerList=document.getElementById('picker-list');
  var pickerEmpty=document.getElementById('picker-empty');
  var pickerCount=document.getElementById('picker-count');
  var pickerAdd=document.getElementById('picker-add');
  var pickerAll=document.getElementById('picker-all');
  var pickerInvert=document.getElementById('picker-invert');
  var pickerClose=document.getElementById('picker-close');
  var pickerCancel=document.getElementById('picker-cancel');
  function clone(value){ return JSON.parse(JSON.stringify(value)); }
  function providerById(id){ return draft.providers.find(function(p){ return p.id===id; }); }
  function providerPayload(){
    return {
      providers: draft.providers.map(function(p){
        return {
          id: p.id, name: p.name||'', endpoint: p.endpoint||'', api_key: p.api_key||'', created_at: p.created_at||0,
          models: (p.models||[]).map(function(m){ return {id: m.id, added_at: m.added_at||0, context_window: m.context_window==null?null:m.context_window, soft_input_budget: m.soft_input_budget==null?null:m.soft_input_budget}; })
        };
      }),
      default_model: draft.default_model?{provider_id:draft.default_model.provider_id,model_id:draft.default_model.model_id}:null
    };
  }
  function providerDraftString(){
    return JSON.stringify(providerPayload());
  }
  function hasUnsavedDraft(){ return providerDraftString()!==providerBaseline; }
  function modelExists(ref){
    return !!ref&&draft.providers.some(function(p){
      return p.id===ref.provider_id&&p.models.some(function(m){ return m.id===ref.model_id; });
    });
  }
  function totalModels(){
    return draft.providers.reduce(function(total,p){ return total+p.models.length; },0);
  }
  function repairDefault(){
    if(modelExists(draft.default_model)){ return; }
    draft.default_model=null;
    for(var i=0;i<draft.providers.length;i++){
      var p=draft.providers[i];
      if(p.models.length){ draft.default_model={provider_id:p.id,model_id:p.models[0].id}; return; }
    }
  }
  function providerLabel(p){
    var name=p.name||'未命名供应商';
    var duplicate=draft.providers.filter(function(other){ return (other.name||'')===(p.name||''); }).length>1;
    if(!duplicate){ return name; }
    var host='';
    try{ host=new URL(p.endpoint).host; }catch(error){}
    return name+(host?' ('+host+')':'');
  }
  function setModelStatus(text,tone){ window.setStatus('model',tone||'',text||''); }
  function providerSnapshotMatches(p,request){
    return !!p&&!!request&&p.endpoint===request.endpoint&&p.api_key===request.api_key&&providerPageToken===providerInitialToken;
  }
  function renderDefaultSelect(){
    var select=document.getElementById('default-model');
    if(!select){ return; }
    select.textContent='';
    defaultOptions=[];
    draft.providers.forEach(function(p){
      p.models.forEach(function(m){ defaultOptions.push({provider_id:p.id,model_id:m.id}); });
    });
    if(!defaultOptions.length){
      var empty=document.createElement('option');
      empty.value=''; empty.disabled=true; empty.textContent='还没有模型，请先在下方添加供应商并获取模型。';
      select.append(empty); select.disabled=true;
      return;
    }
    select.disabled=false;
    draft.providers.forEach(function(p){
      if(!p.models.length){ return; }
      var group=document.createElement('optgroup'); group.label=providerLabel(p);
      p.models.forEach(function(m){
        var index=defaultOptions.findIndex(function(option){ return option.provider_id===p.id&&option.model_id===m.id; });
        var option=document.createElement('option');
        option.value=String(index); option.textContent=m.id;
        group.append(option);
      });
      select.append(group);
    });
    var selected=defaultOptions.findIndex(function(option){
      return !!draft.default_model&&option.provider_id===draft.default_model.provider_id&&option.model_id===draft.default_model.model_id;
    });
    select.value=selected>=0?String(selected):'';
  }
  function providerHost(endpoint){
    try{ return new URL(endpoint).host; }catch(error){ return (endpoint||'').trim()||'未填写端点'; }
  }
  function providerSummaryText(p){
    return providerHost(p.endpoint)+' · '+(p.api_key?'已配置密钥':'未配置密钥');
  }
  function createCheckIcon(){
    var check=document.createElementNS('http://www.w3.org/2000/svg','svg');
    check.setAttribute('class','ico'); check.setAttribute('viewBox','0 0 24 24'); check.setAttribute('aria-hidden','true');
    var checkPath=document.createElementNS('http://www.w3.org/2000/svg','path'); checkPath.setAttribute('d','m5 12 4 4L19 6');
    check.append(checkPath); return check;
  }
  function renderProviderCards(){
    var host=document.getElementById('provider-cards');
    if(!host){ return; }
    if(picker&&!providerById(picker.providerId)){ closePicker(); }
    host.textContent='';
    if(!draft.providers.length){
      var empty=document.createElement('section'); empty.className='settings-section';
      var emptyText=document.createElement('p'); emptyText.className='settings-info';
      emptyText.textContent='还没有供应商。点击「添加供应商」开始配置。';
      empty.append(emptyText); host.append(empty); return;
    }
    draft.providers.forEach(function(p){
      if(!Array.isArray(p.models)){ p.models=[]; }
      var card=document.createElement('section'); card.className='settings-section provider-card'; card.dataset.providerId=p.id;

      var summary=document.createElement('div'); summary.className='provider-summary';
      var identity=document.createElement('div'); identity.className='provider-identity';
      var titleRow=document.createElement('div'); titleRow.className='provider-title-row';
      var title=document.createElement('span'); title.className='provider-title'; title.textContent=p.name||'未命名供应商';
      var count=document.createElement('span'); count.className='provider-count'; count.textContent=p.models.length+' 个模型';
      titleRow.append(title,count);
      var sub=document.createElement('div'); sub.className='provider-sub'; sub.textContent=providerSummaryText(p);
      identity.append(titleRow,sub);
      var summaryActions=document.createElement('div'); summaryActions.className='provider-summary-actions';
      var isEditing=!!editing[p.id];
      var toggle=document.createElement('button'); toggle.type='button'; toggle.className='btn subtle';
      toggle.dataset.action='provider-toggle'; toggle.setAttribute('aria-expanded',isEditing?'true':'false'); toggle.textContent=isEditing?'收起':'编辑';
      toggle.addEventListener('click',function(){ editing[p.id]=!editing[p.id]; renderProviderCards(); });
      var remove=document.createElement('button'); remove.type='button'; remove.className='btn subtle provider-danger';
      remove.dataset.action='provider-delete'; remove.textContent='删除';
      remove.addEventListener('click',function(){ requestProviderDelete(p); });
      summaryActions.append(toggle,remove);
      summary.append(identity,summaryActions); card.append(summary);

      var modelsBlock=document.createElement('div'); modelsBlock.className='provider-models-block';
      var modelsHead=document.createElement('div'); modelsHead.className='provider-models-head';
      var modelsTitle=document.createElement('span'); modelsTitle.className='provider-models-title'; modelsTitle.textContent='已添加的模型';
      var modelsActions=document.createElement('div'); modelsActions.className='probe-row';
      var fetchButton=document.createElement('button'); fetchButton.type='button'; fetchButton.className='btn line-btn';
      fetchButton.dataset.action='provider-fetch'; fetchButton.disabled=!!p.fetching; fetchButton.textContent=p.fetching?'正在获取模型…':'获取模型';
      fetchButton.addEventListener('click',function(){
        if(p.fetching){ return; }
        p.fetchError=''; p.fetchMessage=''; p.fetchCandidates=null;
        var endpoint=(p.endpoint||'').trim(), key=(p.api_key||'').trim();
        if(!(endpoint.indexOf('http://')===0||endpoint.indexOf('https://')===0)){ p.fetchError='请填写以 http:// 或 https:// 开头的 API 端点。'; renderProviderCards(); return; }
        if(!key){ p.fetchError='请先填写 API Key。'; renderProviderCards(); return; }
        pendingFetches[p.id]={endpoint:p.endpoint,api_key:p.api_key};
        p.fetching=true; renderProviderCards();
        post({kind:'provider-fetch',page_token:providerPageToken,provider_id:p.id,endpoint:p.endpoint,api_key:p.api_key});
      });
      modelsActions.append(fetchButton);
      modelsHead.append(modelsTitle,modelsActions);
      modelsBlock.append(modelsHead);
      if(p.fetchError||p.fetchMessage){
        var fetchStatus=document.createElement('p'); fetchStatus.className='status provider-status'+(p.fetchError?' error':'');
        fetchStatus.setAttribute('role','status'); fetchStatus.textContent=p.fetchError||p.fetchMessage; modelsBlock.append(fetchStatus);
      }
      if(!p.models.length){
        var none=document.createElement('p'); none.className='provider-empty';
        none.textContent='尚未添加模型。点击「获取模型」从供应商拉取模型列表。'; modelsBlock.append(none);
      } else {
        var list=document.createElement('div'); list.className='provider-models-list';
        p.models.forEach(function(m){
          var modelRow=document.createElement('div'); modelRow.className='provider-model-row';
          var modelName=document.createElement('span'); modelName.className='provider-model-name'; modelName.textContent=m.id; modelName.title=m.id;
          function limitInput(value,label,placeholder,min,max,key){
            var input=document.createElement('input'); input.type='number'; input.className='provider-model-limit';
            input.min=String(min); input.max=String(max); input.step='1'; input.placeholder=placeholder;
            input.setAttribute('aria-label',m.id+' '+label); input.title=label+'（'+min+'–'+max+'）';
            input.value=value==null?'':String(value);
            input.addEventListener('input',function(){
              var raw=input.value.trim();
              if(raw===''){ m[key]=null; return; }
              var number=Number(raw);
              m[key]=Number.isFinite(number)?Math.trunc(number):null;
            });
            return input;
          }
          var contextInput=limitInput(m.context_window,'上下文窗口','窗口 tokens（默认 32768）',1,2000000,'context_window');
          var softInput=limitInput(m.soft_input_budget,'输入软预算','留空自动',1024,2000000,'soft_input_budget');
          var removeModel=document.createElement('button'); removeModel.type='button'; removeModel.className='btn subtle';
          removeModel.dataset.action='model-delete'; removeModel.textContent='删除';
          removeModel.addEventListener('click',function(){
            var index=p.models.indexOf(m); if(index>=0){ p.models.splice(index,1); }
            if(!p.models.length&&draft.default_model&&draft.default_model.provider_id===p.id){ draft.default_model=null; }
            repairDefault();
            if(totalModels()===0){ draft.default_model=null; setModelStatus('已删除最后一个模型，请添加模型或供应商。',''); }
            renderProviderPage();
          });
          modelRow.append(modelName,contextInput,softInput,removeModel); list.append(modelRow);
        });
        modelsBlock.append(list);
      }
      card.append(modelsBlock);

      if(isEditing){
        var editor=document.createElement('div'); editor.className='provider-editor';
        var nameRow=document.createElement('div'); nameRow.className='field';
        var nameLabel=document.createElement('div'); nameLabel.textContent='供应商名称';
        var nameControl=document.createElement('div');
        var nameInput=document.createElement('input'); nameInput.type='text'; nameInput.dataset.providerField='name';
        nameInput.value=p.name||''; nameInput.placeholder='例如：主网关'; nameInput.setAttribute('aria-label','供应商名称');
        nameInput.addEventListener('input',function(){ p.name=nameInput.value; title.textContent=p.name||'未命名供应商'; renderDefaultSelect(); });
        nameControl.append(nameInput); nameRow.append(nameLabel,nameControl); editor.append(nameRow);

        var endpointRow=document.createElement('div'); endpointRow.className='field';
        var endpointLabel=document.createElement('div'); endpointLabel.textContent='API 端点';
        var endpointControl=document.createElement('div');
        var endpointInput=document.createElement('input'); endpointInput.type='url'; endpointInput.value=p.endpoint||'';
        endpointInput.placeholder='https://api.example.com/v1'; endpointInput.setAttribute('aria-label','API 端点');
        endpointInput.addEventListener('input',function(){ p.endpoint=endpointInput.value; sub.textContent=providerSummaryText(p); renderDefaultSelect(); });
        endpointControl.append(endpointInput); endpointRow.append(endpointLabel,endpointControl); editor.append(endpointRow);

        var keyRow=document.createElement('div'); keyRow.className='field';
        var keyLabel=document.createElement('div'); keyLabel.textContent='API Key';
        var keyControl=document.createElement('div'); keyControl.className='field-control';
        var keyInput=document.createElement('input'); keyInput.type=revealed[p.id]?'text':'password'; keyInput.value=p.api_key||'';
        keyInput.placeholder='sk-...'; keyInput.spellcheck=false; keyInput.autocomplete='new-password'; keyInput.setAttribute('aria-label','API Key');
        keyInput.addEventListener('input',function(){ p.api_key=keyInput.value; sub.textContent=providerSummaryText(p); });
        var revealKey=document.createElement('button'); revealKey.type='button'; revealKey.className='btn line-btn'; revealKey.textContent=revealed[p.id]?'隐藏':'显示';
        revealKey.addEventListener('click',function(){ revealed[p.id]=!revealed[p.id]; renderProviderCards(); });
        keyControl.append(keyInput,revealKey); keyRow.append(keyLabel,keyControl); editor.append(keyRow);
        card.append(editor);
      }
      host.append(card);
    });
  }
  function renderProviderPage(){ renderProviderCards(); renderDefaultSelect(); }
  function closePicker(){
    var current=picker;
    picker=null;
    if(current){
      var p=providerById(current.providerId);
      if(p){ p.fetchCandidates=null; }
    }
    if(pickerDialog&&pickerDialog.open){ pickerDialog.close(); }
  }
  function requestProviderDelete(p){
    if(!providerDeleteDialog){ return; }
    var detail='供应商「'+(p.name||'未命名供应商')+'」及其下 '+(p.models||[]).length+' 个模型会一并删除。';
    if(draft.default_model&&draft.default_model.provider_id===p.id){ detail+='默认模型会改选其他模型。'; }
    providerDeleteDetail.textContent=detail;
    pendingProviderDelete=p.id;
    providerDeleteDialog.returnValue='';
    providerDeleteDialog.showModal();
  }
  function confirmProviderDelete(){
    var id=pendingProviderDelete;
    pendingProviderDelete=null;
    if(!id){ return; }
    var p=providerById(id);
    if(!p){ return; }
    if(picker&&picker.providerId===id){ closePicker(); }
    var index=draft.providers.indexOf(p);
    if(index>=0){ draft.providers.splice(index,1); }
    delete pendingFetches[id]; delete revealed[id]; delete editing[id];
    repairDefault(); renderProviderPage();
  }
  function visiblePickerItems(){
    if(!picker){ return []; }
    var query=picker.query.trim().toLowerCase();
    if(!query){ return picker.items; }
    return picker.items.filter(function(id){ return id.toLowerCase().indexOf(query)>=0; });
  }
  function selectedPickerCount(){
    if(!picker){ return 0; }
    var selected=0;
    picker.items.forEach(function(id){ if(picker.selected[id]){ selected++; } });
    return selected;
  }
  function updatePickerFooter(items){
    if(!picker){ return; }
    var visible=items||visiblePickerItems();
    var total=picker.items.length, selected=selectedPickerCount();
    pickerCount.textContent='已选 '+selected+' / '+total+(visible.length!==total?'（当前显示 '+visible.length+' 个）':'');
    pickerAll.textContent='全选（当前 '+visible.length+' 个）';
    pickerInvert.textContent='反选（当前 '+visible.length+' 个）';
    pickerAll.disabled=visible.length===0;
    pickerInvert.disabled=visible.length===0;
    pickerAdd.disabled=selected===0;
    pickerAdd.textContent=selected>0?'添加 '+selected+' 个':'添加';
  }
  function renderPickerList(resetScroll){
    if(!picker){ return; }
    var scroll=pickerList.scrollTop;
    pickerList.textContent='';
    var items=visiblePickerItems();
    items.forEach(function(id){
      var label=document.createElement('label'); label.className='model-option';
      label.dataset.modelId=id;
      var wrap=document.createElement('span'); wrap.className='check-wrap';
      var checkbox=document.createElement('input'); checkbox.type='checkbox'; checkbox.checked=!!picker.selected[id];
      checkbox.addEventListener('change',function(){
        if(!picker){ return; }
        picker.selected[id]=checkbox.checked;
        label.classList.toggle('is-selected',checkbox.checked);
        updatePickerFooter();
      });
      wrap.append(checkbox,createCheckIcon());
      var text=document.createElement('span'); text.className='model-option-name'; text.textContent=id; text.title=id;
      label.append(wrap,text); pickerList.append(label);
    });
    pickerEmpty.hidden=items.length>0;
    pickerEmpty.textContent=picker.query.trim()?'没有匹配的模型。':'没有可添加的模型。';
    if(resetScroll){ pickerList.scrollTop=0; } else { pickerList.scrollTop=scroll; }
    updatePickerFooter(items);
  }
  function openPicker(providerId){
    var p=providerById(providerId);
    if(!p||!Array.isArray(p.fetchCandidates)||!p.fetchCandidates.length){ return; }
    if(!pickerDialog){ return; }
    var existing=Object.create(null); p.models.forEach(function(m){ existing[m.id]=true; });
    var seen=Object.create(null), items=[];
    p.fetchCandidates.forEach(function(id){
      if(typeof id!=='string'||!id||existing[id]||seen[id]){ return; }
      seen[id]=true; items.push(id);
    });
    if(!items.length){ p.fetchMessage='接口返回的模型都已添加。'; p.fetchCandidates=null; renderProviderCards(); return; }
    picker={providerId:providerId, items:items, selected:Object.create(null), query:''};
    pickerTitle.textContent='为「'+(p.name||'未命名供应商')+'」选择模型';
    pickerContext.textContent='共 '+items.length+' 个可添加的模型；已添加的模型不会显示在这里。';
    pickerSearch.value='';
    renderPickerList(true);
    if(!pickerDialog.open){ pickerDialog.showModal(); }
    pickerSearch.focus();
  }
  function confirmPicker(){
    if(!picker){ return; }
    var p=providerById(picker.providerId);
    if(!p){ closePicker(); return; }
    var added=[], now=Date.now(), offset=0;
    picker.items.forEach(function(id){
      if(!picker.selected[id]){ return; }
      if(p.models.some(function(m){ return m.id===id; })){ return; }
      added.push(id); p.models.push({id:id, added_at:now+offset++, context_window:null, soft_input_budget:null});
    });
    var providerId=p.id;
    closePicker();
    p.fetchError=''; p.fetchMessage='';
    if(!modelExists(draft.default_model)&&added.length){ draft.default_model={provider_id:providerId,model_id:added[0]}; }
    renderProviderPage();
  }
  window.onProviderModels=function(payload){
    if(!payload){ return; }
    var id=payload.provider_id;
    var p=providerById(id), request=pendingFetches[id];
    if(!p||!request){ return; }
    delete pendingFetches[id];
    p.fetching=false;
    if(!providerSnapshotMatches(p,request)){ renderProviderCards(); return; }
    if(payload.ok){
      p.fetchError='';
      var raw=Array.isArray(payload.models)?payload.models.slice():[];
      var seen=Object.create(null); p.models.forEach(function(m){ seen[m.id]=true; });
      var selectable=[];
      raw.forEach(function(modelId){
        if(typeof modelId!=='string'||!modelId.trim()||seen[modelId]){ return; }
        seen[modelId]=true; selectable.push(modelId);
      });
      p.fetchCandidates=selectable;
      p.fetchMessage=selectable.length?'':(raw.length?'接口返回的模型都已添加。':'接口返回了空的模型列表。');
      renderProviderCards();
      if(selectable.length){ openPicker(id); }
    } else {
      p.fetchCandidates=null; p.fetchError=payload.error||'获取模型列表失败。'; p.fetchMessage='';
      renderProviderCards();
    }
  };
  window.applyProviderSettings=function(payload){
    if(!payload){ return; }
    closePicker();
    var next={providers:clone(payload.providers||[]),default_model:payload.default_model?{provider_id:payload.default_model.provider_id,model_id:payload.default_model.model_id}:null};
    var nextBaseline=JSON.stringify({providers:next.providers,default_model:next.default_model});
    if(hasUnsavedDraft()){
      providerBaseline=nextBaseline;
      window.setStatus('model','','设置已在后台更新；当前页有未保存修改，保存将以当前页为准。');
      return;
    }
    providerBaseline=nextBaseline;
    draft=next;
    renderProviderPage();
  };
  window.providerDraftSaved=function(payload){
    if(!payload){ return; }
    closePicker();
    draft={providers:clone(payload.providers||[]),default_model:payload.default_model?{provider_id:payload.default_model.provider_id,model_id:payload.default_model.model_id}:null};
    providerBaseline=providerDraftString();
    renderProviderPage();
  };
  (function initProviders(){
    var initial={page_token:0,providers:[],default_model:null}, failed=false;
    try{
      var node=document.getElementById('providers-initial');
      initial=JSON.parse((node&&node.textContent)||'{}')||{};
    }catch(error){ failed=true; }
    draft={providers:clone(initial.providers||[]),default_model:initial.default_model?{provider_id:initial.default_model.provider_id,model_id:initial.default_model.model_id}:null};
    providerBaseline=providerDraftString();
    providerPageToken=initial.page_token||0;
    providerInitialToken=providerPageToken;
    repairDefault();
    renderProviderPage();
    if(failed){ window.setStatus('model','error','供应商配置无法读取，请刷新设置页重试。'); }
    if(pickerDialog){
      pickerClose.addEventListener('click',closePicker);
      pickerCancel.addEventListener('click',closePicker);
      pickerAdd.addEventListener('click',confirmPicker);
      pickerAll.addEventListener('click',function(){
        if(!picker){ return; }
        visiblePickerItems().forEach(function(id){ picker.selected[id]=true; });
        renderPickerList(false);
      });
      pickerInvert.addEventListener('click',function(){
        if(!picker){ return; }
        visiblePickerItems().forEach(function(id){ picker.selected[id]=!picker.selected[id]; });
        renderPickerList(false);
      });
      pickerSearch.addEventListener('input',function(){
        if(!picker){ return; }
        picker.query=pickerSearch.value;
        renderPickerList(true);
      });
      pickerDialog.addEventListener('cancel',function(event){ event.preventDefault(); closePicker(); });
      pickerDialog.addEventListener('click',function(event){ if(event.target===pickerDialog){ closePicker(); } });
    }
    if(providerDeleteDialog){
      providerDeleteDialog.addEventListener('close',function(){
        if(providerDeleteDialog.returnValue==='delete'){ confirmProviderDelete(); }
        else { pendingProviderDelete=null; }
      });
    }
    var add=document.querySelector('[data-action=provider-add]');
    if(add){ add.addEventListener('click',function(){
      var id='p-'+Date.now().toString(16)+'-'+(++providerSeq);
      draft.providers.push({id:id,name:'',endpoint:'',api_key:'',created_at:Date.now(),models:[]});
      editing[id]=true; delete revealed[id];
      renderProviderPage();
      var host=document.getElementById('provider-cards');
      var card=host?host.querySelector('[data-provider-id="'+id+'"]'):null;
      if(card){
        card.scrollIntoView({block:'nearest'});
        var nameField=card.querySelector('[data-provider-field="name"]');
        if(nameField){ nameField.focus(); }
      }
    }); }
    var defaultSelect=document.getElementById('default-model');
    if(defaultSelect){ defaultSelect.addEventListener('change',function(){
      var option=defaultOptions[Number(defaultSelect.value)];
      draft.default_model=option?{provider_id:option.provider_id,model_id:option.model_id}:null;
      renderDefaultSelect();
    }); }
  })();

})();"#;

/// 把任意可序列化值变成可安全嵌入脚本或 JSON 块的 JS 字面量。
pub(crate) fn script_literal<T: serde::Serialize + ?Sized>(value: &T) -> String {
    serde_json::to_string(value)
        .unwrap_or_else(|_| "null".to_owned())
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

fn memory_section(page: &SettingsPage<'_>) -> String {
    format!(
        r#"<section class="settings-section"><h2>长期记忆</h2>
  <p class="settings-info">AI 在对话中记下的偏好、事实和决定会保存在这里，并随 WebDAV 同步到其它设备（明文保存）。删除会同步到所有设备。要修改内容：在对话里让 AI 更新，或删除后重新说一次。</p>
  <p class="settings-info" id="memory-semantic">{semantic}</p>
  <div class="memory-toolbar">
    <button class="btn soft" type="button" id="memory-clear">清空全部记忆</button>
    <span class="status" id="memory-status" role="status"></span>
  </div>
  <div class="memory-list" id="memory-list"></div>
  <p class="settings-info" id="memory-empty" hidden>还没有记忆。在对话里说「记住……」或让 AI 记住你的偏好，就会出现在这里。</p>
</section>
<script type="application/json" id="memories-initial">{initial}</script>"#,
        initial = script_literal(page.memories),
        semantic = escape(page.memory_semantic),
    )
}

const MEMORY_SCRIPT: &str = r#"(function(){
  var list=document.getElementById('memory-list');
  if(!list){ return; }
  var empty=document.getElementById('memory-empty');
  var clear=document.getElementById('memory-clear');
  var status=document.getElementById('memory-status');
  var dialog=document.getElementById('memory-dialog');
  var heading=document.getElementById('memory-title');
  var detail=document.getElementById('memory-detail');
  var confirmButton=document.getElementById('memory-confirm');
  var items=[], loadError='', busy=false, pendingMemory=null;
  var kindLabels={preference:'偏好',fact:'事实',decision:'决定',note:'备注'};
  function updateControls(){ clear.disabled=busy||!!loadError; }
  function render(){
    list.textContent='';
    empty.hidden=items.length>0||!!loadError;
    items.forEach(function(item){
      var card=document.createElement('article'); card.className='memory-card'; card.dataset.id=item.id;
      var head=document.createElement('div'); head.className='memory-head';
      var kind=document.createElement('span'); kind.className='memory-kind '+item.kind; kind.textContent=kindLabels[item.kind]||'备注';
      var time=document.createElement('time'); time.className='memory-time'; time.dateTime=new Date(item.updated_at).toISOString(); time.textContent=new Date(item.updated_at).toLocaleString();
      var remove=document.createElement('button'); remove.type='button'; remove.className='btn subtle memory-delete'; remove.dataset.action='memory-delete'; remove.dataset.id=item.id; remove.textContent='删除'; remove.setAttribute('aria-label','删除记忆：'+String(item.text||'').slice(0,24));
      head.append(kind,time,remove);
      var body=document.createElement('p'); body.className='memory-text'; body.textContent=item.text;
      card.append(head,body);
      if(item.tags&&item.tags.length){
        var tags=document.createElement('div'); tags.className='memory-tags';
        item.tags.forEach(function(tag){ var chip=document.createElement('span'); chip.className='memory-tag'; chip.textContent='#'+tag; tags.append(chip); });
        card.append(tags);
      }
      list.append(card);
    });
    updateControls();
  }
  window.applyMemories=function(next,error){
    items=Array.isArray(next)?next:[];
    loadError=typeof error==='string'?error:'';
    busy=false;
    render();
    if(loadError){ window.setMemoryStatus?.('error',loadError); } else { window.setMemoryStatus?.('', ''); }
  };
  window.setMemoryStatus=function(tone,text){
    status.className='status'+(tone?' '+tone:'');
    status.textContent=text||'';
    busy=false;
    updateControls();
  };
  function openDialog(target,title,sentence){
    pendingMemory=target;
    heading.textContent=title;
    detail.textContent=sentence;
    confirmButton.textContent=target.kind==='one'?'删除':'清空全部';
    dialog.returnValue='';
    if(!dialog.open){ dialog.showModal(); }
  }
  document.addEventListener('click',function(event){
    var action=event.target.closest('[data-action="memory-delete"]');
    if(action){
      if(busy){ return; }
      openDialog({kind:'one',id:action.dataset.id},'删除这条记忆？','所有设备上的这条记忆都会删除，无法恢复。');
      return;
    }
    if(event.target.closest('#memory-clear')){
      if(busy||loadError){ return; }
      var sentence=items.length
        ? '将删除全部 '+items.length+' 条记忆；下次同步成功时，其它设备上已同步的记忆也会一并删除（以那次同步开始时可见的为准）。无法恢复。'
        : '本机没有记忆；下次同步成功时，其它设备上已同步的记忆会被删除（以那次同步开始时可见的为准）。无法恢复。';
      openDialog({kind:'all'},'清空全部记忆？',sentence);
    }
  });
  dialog.addEventListener('close',function(){
    var target=pendingMemory;
    pendingMemory=null;
    if(dialog.returnValue!=='confirm'||!target){ return; }
    busy=true;
    updateControls();
    if(target.kind==='one'){ post({kind:'memory-delete',id:target.id}); }
    else { post({kind:'memory-clear'}); }
  });
  dialog.addEventListener('cancel',function(){ pendingMemory=null; });
  var initial=[];
  try{ initial=JSON.parse(document.getElementById('memories-initial').textContent||'[]'); }catch(error){ initial=[]; }
  var page=document.querySelector('[data-page="memory"]');
  window.applyMemories(initial,(page&&page.dataset.memoryError)||'');
})();"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn settings_page_fixture() -> SettingsPage<'static> {
        SettingsPage {
            providers: &[],
            default_model: None,
            page_token: 1,
            language: "简体中文",
            source_language: "auto",
            quick_hotkey: "Alt+Q",
            restore_minutes: 3,
            launch_at_login: false,
            active_hotkey: None,
            tavily_api_key: "",
            theme: "system",
            webdav_state: "{}",
            update_state: "{}",
            status: "",
            memories: &[], memory_error: "",
            memory_semantic: "",
        }
    }

    #[test]
    fn style_has_an_explicit_light_dark_and_system_color_scheme() {
        assert!(CSS.contains(":root[data-theme=\"light\"] { color-scheme: light; }"));
        assert!(CSS.contains(":root[data-theme=\"dark\"] { color-scheme: dark; }"));
        assert!(
            CSS.contains(":root[data-theme=\"system\"] { color-scheme: light dark; }"),
            "跟随系统时要把配色交回 color-scheme，系统切换才能即时生效"
        );
    }

    #[test]
    fn panel_and_toolbar_close_on_escape() {
        let page = panel_page(&PanelPage {
            kind: PanelKind::Quick,
            target: "",
            pinned: false,
            conversation: "",
        });
        assert!(page.contains("event.key!=='Escape'"), "小窗要接住 Esc：{page}");
        assert!(page.contains("post({kind:'escape'})"));
        assert!(page.contains(r#"data-action="close">"#), "未固定小窗应显示关闭按钮");
        let bar = toolbar_page(false);
        assert!(bar.contains("event.key!=='Escape'"), "浮条也要接住 Esc：{bar}");
        assert!(bar.contains("action:'hide'"));
    }

    #[test]
    fn every_panel_has_a_new_conversation_button() {
        for kind in [
            PanelKind::Translate,
            PanelKind::Search,
            PanelKind::Explain,
            PanelKind::Quick,
        ] {
            let page = panel_page(&PanelPage {
                kind,
                target: "",
                pinned: false,
                conversation: "",
            });
            let new = page
                .find(r#"data-action="new""#)
                .unwrap_or_else(|| panic!("{kind:?} 缺少新对话按钮：{page}"));
            let pin = page
                .find(r#"data-action="pin""#)
                .unwrap_or_else(|| panic!("{kind:?} 缺少置顶按钮：{page}"));
            let close = page
                .find(r#"data-action="close""#)
                .unwrap_or_else(|| panic!("{kind:?} 缺少关闭按钮：{page}"));
            assert!(new < pin, "{kind:?} 的新对话按钮应排在置顶按钮之前");
            assert!(pin < close, "{kind:?} 的置顶按钮应排在关闭按钮之前");
            assert!(page.contains(r#"title="新对话""#), "{kind:?} 缺少按钮标题");
            assert!(
                page.contains(r#"aria-label="新对话""#),
                "{kind:?} 缺少无障碍名称"
            );
        }
    }

    #[test]
    fn chat_page_has_every_hook_the_script_uses() {
        let page = chat_page(&ChatPage {
            model_state: "{}",
            history: "<p>今天</p>",
            title: "问个问题",
            conversation: "<p>回答</p>",
            hint: "",
        });
        for id in ["history", "title", "content", "composer", "draft", "find-history", "hint"] {
            assert!(page.contains(&format!("id=\"{id}\"")), "缺少 {id}：{page}");
        }
        assert!(page.contains("window.setHistory"));
        assert!(page.contains("window.setConversation"));
        assert!(page.contains("id=\"history-sentinel\""), "历史列表要有滚动哨兵");
        assert!(page.contains("window.appendHistory"), "要能增量追加历史");
        assert!(page.contains("window.refreshHistory"), "同步轮询只能刷新首屏，不能重绘已翻页列表");
        assert!(page.contains("window.appendHistory=function(html,more,offset,epoch)"));
        assert!(
            page.contains("kind:'history-more',offset:offset,limit:20,epoch:historyEpoch"),
            "滚到底要能再要一批"
        );
        assert!(page.contains("if(epoch!==historyEpoch){ return; }"), "旧代次响应必须丢弃");
        assert!(page.contains("if(offset!==loaded)"), "只接受与已加载条数匹配的追加响应");
        assert!(page.contains("rootMargin:'200px'"), "提前 200 像素开始加载");
        assert!(page.contains("group==='today'?'今天':'更早'"), "追加的组要自带标题");
        assert!(page.contains("window.prependTranscript"), "正文要能往前追加");
        assert!(page.contains("window.setOlder"), "要能告诉页面还有没有更早的");
        assert!(page.contains("kind:'older'"), "上滚到顶要再要一批正文");
        assert!(page.contains("data-action=\"settings\""));
        assert!(
            page.contains(r#"<textarea id="draft" aria-label="消息输入" rows="1"></textarea>"#),
            "会话输入框不该带占位文案：{page}"
        );
    }

    #[test]
    fn history_sidebar_exposes_a_keyboard_reachable_resize_handle() {
        // Windows 检出可能把 CSS 转成 CRLF；断言只关心规则内容，不关心换行符。
        let css = CSS.replace("\r\n", "\n");
        let page = chat_page(&ChatPage {
            model_state: "{}",
            history: "<p>今天</p>",
            title: "问个问题",
            conversation: "<p>回答</p>",
            hint: "",
        });
        assert!(
            page.contains(r#"<div class="side-resizer" id="side-resizer" role="separator" aria-orientation="vertical""#),
            "历史栏右缘要有分隔条：{page}"
        );
        assert!(page.contains(r#"aria-controls="history""#));
        assert!(page.contains(r#"tabindex="0""#), "分隔条要能用键盘聚焦调整");
        assert!(page.contains("SIDEBAR_MIN=180") && page.contains("SIDEBAR_MAX=520") && page.contains("SIDEBAR_ROOM=360"));
        assert!(page.contains("localStorage.setItem(SIDEBAR_KEY"), "拖出来的宽度要记住");
        // 窄窗的默认宽度走同一个变量，分隔条位置才能一直贴着栏的右缘。
        assert!(css.contains(".side-resizer {\n  position: absolute;"));
        assert!(css.contains("left: var(--sidebar-w);"));
        assert!(css.contains("@media (max-width: 860px) {\n  .app-body { --sidebar-w: 204px; }"));
        assert!(css.contains("@media (max-width: 580px) {\n  .app-body { --sidebar-w: 164px; }"));
    }

    #[test]
    fn thinking_button_reflects_the_requested_state_in_both_windows() {
        let chat = ChatPage {
            model_state: "{}",
            history: "",
            title: "",
            conversation: "",
            hint: "",
        };
        let on = chat_page_with_thinking(&chat, true);
        let off = chat_page_with_thinking(&chat, false);
        assert!(on.contains(r#"data-action="thinking" aria-pressed="true""#), "{on}");
        assert!(off.contains(r#"data-action="thinking" aria-pressed="false""#), "{off}");
        assert!(on.contains("name==='thinking'"), "完整窗口要能点击切换：{on}");
        assert!(on.contains("name==='approval-allow'"), "完整窗口要能回应审批卡：{on}");
        assert!(chat_page(&chat).contains(r#"aria-pressed="true""#), "完整窗口默认开思考");

        let quick = PanelPage {
            kind: PanelKind::Quick,
            target: "",
            pinned: false,
            conversation: "",
        };
        let small = panel_page(&quick);
        let small_on = panel_page_with_thinking(&quick, true);
        assert!(small.contains(r#"data-action="thinking" aria-pressed="false""#), "{small}");
        assert!(small.contains("name==='thinking'"), "小窗也要能点击切换：{small}");
        assert!(small.contains("name==='approval-allow'"), "小窗也要能回应审批卡：{small}");
        assert!(small_on.contains(r#"data-action="thinking" aria-pressed="true""#), "{small_on}");
        assert!(small_on.contains("window.setThinking"));
        fn composer_part(page: &str) -> &str {
            page.split("<form class=\"composer\" id=\"composer\">")
                .nth(1)
                .and_then(|rest| rest.split("</form>").next())
                .unwrap_or("")
        }
        assert!(composer_part(&on).contains(r#"data-action="thinking""#), "完整窗口的思考按钮应放在输入框工具栏：{on}");
        assert!(composer_part(&small_on).contains(r#"data-action="thinking""#), "小窗的思考按钮应放在输入框工具栏：{small_on}");
        assert!(
            !on[..on.find("<div class=\"feed\"").expect("完整窗口缺少正文容器")].contains(r#"data-action="thinking""#),
            "完整窗口的思考按钮不应留在顶栏：{on}"
        );
        assert!(
            !small[..small.find("id=\"float-body\"").expect("小窗缺少正文容器")].contains(r#"data-action="thinking""#),
            "小窗的思考按钮不应留在标题栏：{small}"
        );
        // 设置页不再有「禁用思考」：思考跟着会话与窗口走。
        let settings = settings_page_fixture();
        let page = settings_page(&settings);
        assert!(!page.contains("quick_disable_thinking"), "{page}");
        assert!(!page.contains("快捷功能禁用思考"), "{page}");
    }

    #[test]
    fn composer_carries_a_compact_permission_select() {
        let chat = ChatPage {
            model_state: "{}",
            history: "",
            title: "",
            conversation: "",
            hint: "",
        };
        for (permission, value, label) in [
            (ToolPermission::Ask, "ask", "用户审批"),
            (ToolPermission::Auto, "auto", "自动审批"),
            (ToolPermission::Full, "full", "完全控制"),
        ] {
            let html = chat_page_with_state(&chat, true, permission);
            assert!(html.contains(r#"id="tool-permission""#), "{html}");
            assert!(html.contains(r#"aria-label="工具审批方式""#), "{html}");
            assert!(
                html.contains(&format!(r#"<option value="{value}" selected>{label}</option>"#)),
                "当前审批方式应选中：{html}"
            );
            assert!(html.contains("permission.addEventListener('change'"), "{html}");
            assert!(html.contains("permission.disabled=running"), "{html}");
            assert!(html.contains("permissionBusy"), "{html}");
            assert!(html.contains("window.setPermission=function"), "{html}");
            assert!(html.contains("window.setPermissionBusy=function"), "{html}");
            assert!(html.contains("window.revertPermission=function"), "{html}");
            assert!(html.contains("permissionConfirmed=permission.value"), "{html}");
        }
        let quick = PanelPage {
            kind: PanelKind::Quick,
            target: "",
            pinned: false,
            conversation: "",
        };
        let small = panel_page_with_state(&quick, false, ToolPermission::Full);
        assert!(small.contains(r#"<option value="full" selected>完全控制</option>"#), "{small}");
        assert!(small.contains("window.setPermission=function"), "{small}");
        // 下拉放在输入框工具栏的左侧按钮组里，紧跟思考按钮。
        let composer = small
            .split("<div class=\"compose-actions\"><div>")
            .nth(1)
            .and_then(|rest| rest.split("</div><div>").next())
            .unwrap_or("");
        assert!(composer.contains(r#"data-action="thinking""#), "{composer}");
        assert!(composer.contains(r#"id="tool-permission""#), "审批下拉应在输入框工具栏：{composer}");
    }

    #[test]
    fn settings_page_no_longer_offers_tool_permission() {
        let page = settings_page(&settings_page_fixture());
        assert!(!page.contains(r#"data-field="tool_permission""#), "{page}");
        assert!(!page.contains("工具权限"), "{page}");
        assert!(!page.contains("用户审批——每次工具调用都要你允许"), "{page}");
    }

    #[test]
    fn chat_inputs_stay_blank_until_typed() {
        for kind in [
            PanelKind::Translate,
            PanelKind::Explain,
            PanelKind::Quick,
        ] {
            let page = panel_page(&PanelPage {
                kind,
                target: "简体中文",
                pinned: false,
                conversation: "",
            });
            assert!(
                !page.contains("placeholder="),
                "{kind:?} 小窗的输入框不该有占位文案"
            );
            assert!(page.contains(r#"<textarea id="draft" aria-label="#));
        }
        let chat = chat_page(&ChatPage {
            model_state: "{}",
            history: "",
            title: "",
            conversation: "",
            hint: "",
        });
        assert!(!chat.contains("继续这个会话"), "会话输入框不该有占位文案");
    }

    #[test]
    fn chat_composers_have_no_network_toggle_but_the_selection_bar_keeps_its_search() {
        let chat = chat_page(&ChatPage { model_state: "{}", history: "", title: "", conversation: "", hint: "" });
        let panel = panel_page(&PanelPage { kind: PanelKind::Quick, target: "", pinned: false, conversation: "" });
        for page in [chat, panel] {
            assert!(!page.contains(r#"id="web-search""#), "{page}");
            assert!(!page.contains("window.setSearchAvailable"), "对话框脚本不应再有联网开关：{page}");
            assert!(!page.contains("aiToolSearch"), "{page}");
            assert!(!page.contains("search.getAttribute"), "{page}");
        }
        let bar = toolbar_page(false);
        assert!(bar.contains(r#"aria-label="联网搜索""#), "划词浮条的搜索入口必须保留");
        assert!(bar.contains("window.setSearchAvailable"));
    }

    #[test]
    fn interface_has_no_pointer_following_glow() {
        assert!(!COMMON_SCRIPT.contains("pointermove"), "脚本不应再监听指针追光");
        assert!(!COMMON_SCRIPT.contains("pointer-glow"), "脚本不应再切换追光状态");
        assert!(!CSS.contains("pointer-glow"), "样式不应再响应追光状态");
        assert!(!CSS.contains("body::after"), "页面不应再绘制跟随指针的覆盖层");
        assert!(!CSS.contains("var(--px"), "页面不应再使用指针横坐标");
        assert!(!CSS.contains("var(--py"), "页面不应再使用指针纵坐标");
        assert!(!CSS.contains("var(--glow"), "页面不应再保留追光颜色令牌");
    }

    #[test]
    fn every_page_gets_the_custom_tooltip_layer() {
        for selector in [".aitool-tip {", ".aitool-tip.is-visible", ".aitool-tip-mark", "@media (forced-colors: active)"] {
            assert!(CSS.contains(selector), "提示层缺少样式：{selector}");
        }
        assert!(CSS.contains("backdrop-filter: blur(var(--blur-2)) saturate(165%)"), "提示层应延续玻璃质感");
        for hook in ["data-tip", "aitool-tip", "MutationObserver", "pointerover", "focusin"] {
            assert!(COMMON_SCRIPT.contains(hook), "公共脚本缺少自定义提示逻辑：{hook}");
        }
        assert!(CSS.contains(".aitool-tip.is-compact {"), "划词工具条需要单行紧凑提示");
        assert!(CSS.contains("text-overflow: ellipsis"), "紧凑提示应在窗口内省略而不能被裁切");
        assert!(COMMON_SCRIPT.contains("is-compact"), "提示脚本应识别窄小窗口并切换紧凑样式");
    }

    #[test]
    fn select_menus_use_custom_motion_and_global_scrollbars() {
        assert!(!SELECT_CSS.contains("::picker(select)"), "不再依赖原生 select 弹出层");
        assert!(!SELECT_CSS.contains("appearance: base-select"), "原生弹出层无法继承全局滚动条与开关动画");
        for marker in [
            ".select-menu {",
            ".select-menu.is-open",
            ".select-menu.is-closing",
            "@keyframes select-menu-in",
            "@keyframes select-menu-out",
            "@keyframes select-option-in",
            "cubic-bezier(.16, 1, .3, 1)",
            "cubic-bezier(.4, 0, .9, .35)",
            "overflow-y: auto",
            "prefers-reduced-motion: reduce",
        ] {
            assert!(SELECT_CSS.contains(marker), "自绘下拉缺少样式：{marker}");
        }
        assert!(!SELECT_CSS.contains("::-webkit-scrollbar"), "下拉层应沿用全局滚动条，不另写一套");
        for hook in [
            "aria-haspopup",
            "aria-expanded",
            "aria-activedescendant",
            "animationend",
            "pointerdown",
            "is-closing",
        ] {
            assert!(COMMON_SCRIPT.contains(hook), "公共脚本缺少下拉交互：{hook}");
        }
        let panel = panel_page(&PanelPage {
            kind: PanelKind::Translate,
            target: "auto",
            pinned: false,
            conversation: "",
        });
        assert!(panel.contains(r#"select[aria-expanded="true"]"#), "小窗 Esc 要先交给打开的下拉菜单");
        assert!(!panel.contains("select:is(:open)"), "小窗不再查询原生弹出状态");
    }

    #[test]
    fn full_window_reading_column_is_wider() {
        let value = CSS
            .split_once("--reading-w: ")
            .expect("应保留阅读列宽度令牌")
            .1
            .split(';')
            .next()
            .expect("阅读列令牌应有结尾");
        let width: u32 = value
            .trim_end_matches("px")
            .parse()
            .expect("阅读列宽度应是像素值");
        assert!(width >= 800, "阅读列太窄了：{width}px");
    }

    #[test]
    fn work_chain_fills_the_reading_column() {
        let start = CSS.find(".response details.work-chain {").expect("应有工作流样式块");
        let block = &CSS[start..start + CSS[start..].find('}').expect("工作链样式块应有结尾")];
        let limits = block
            .lines()
            .map(str::trim)
            .filter(|line| line.starts_with("max-width:"))
            .collect::<Vec<_>>();
        assert_eq!(
            limits,
            vec!["max-width: 100%;"],
            "工作链不应再被更窄的 max-width 限制"
        );
    }

    #[test]
    fn thinking_bulb_does_not_rotate_as_the_expand_chevron() {
        assert!(
            CSS.contains(".response .work-chain .work-thinking > summary > .ico {"),
            "思考行的灯泡不能沿用展开箭头的样式"
        );
        assert!(
            CSS.contains(".response .work-chain .work-thinking[open] > summary > .ico {"),
            "展开时只旋转思考行末尾的箭头"
        );
    }

    #[test]
    fn chat_page_escapes_the_title_and_shows_the_hint() {
        let page = chat_page(&ChatPage {
            model_state: "{}",
            history: "",
            title: "<script>x</script>",
            conversation: "",
            hint: "还没有配置密钥",
        });
        assert!(!page.contains("<script>x</script>"), "{page}");
        assert!(page.contains("&lt;script&gt;"), "{page}");
        assert!(page.contains("还没有配置密钥"));
    }

    #[test]
    fn translation_panel_puts_the_target_preference_above_the_transcript() {
        let page = panel_page(&PanelPage {
            kind: PanelKind::Translate,
            target: "English",
            pinned: false,
            conversation: &format!("{}<p>先恢复剪贴板。</p>", crate::full::user_message("Restore the clipboard.")),
        });
        assert!(page.contains("翻译"), "{page}");
        assert!(page.contains("Restore the clipboard."), "{page}");
        assert!(page.contains(r#"<label for="target">目标语言</label>"#));
        assert!(page.contains(r#"<option value="English" selected>英语</option>"#), "{page}");
        assert!(page.contains("id=\"content\""), "{page}");
        assert!(page.contains("data-action=\"continue\""), "{page}");
        assert!(page.contains("切走焦点即收起"), "{page}");
    }

    #[test]
    fn quick_panel_shows_the_question_as_a_bubble_without_a_source_box() {
        let page = panel_page(&PanelPage {
            kind: PanelKind::Quick,
            target: "简体中文",
            pinned: true,
            conversation: &format!("{}<p>等系统返回选区。</p>", crate::full::user_message("为什么本地划词也会慢？")),
        });
        assert!(page.contains("<div class=\"user-bubble\">"), "{page}");
        assert!(
            !page.contains("<details class=\"source-box\""),
            "快捷聊天不该有原文盒子：{page}"
        );
        assert!(page.contains("aria-pressed=\"true\""), "{page}");
        assert!(page.contains("已置顶"), "{page}");
        assert!(page.contains(r#"data-action="close">"#), "固定小窗应显示关闭按钮");
    }

    #[test]
    fn pinned_panel_still_answers_escape_and_says_so() {
        let page = panel_page(&PanelPage {
            kind: PanelKind::Translate,
            target: "English",
            pinned: true,
            conversation: "<p>正文</p>",
        });
        assert!(page.contains("已置顶 · Esc 或关闭按钮收起"), "{page}");
        assert!(
            !page.contains("if(pin.getAttribute('aria-pressed')==='true')"),
            "置顶时页面不该自己挡掉 Esc：{page}"
        );
        assert!(page.contains("kind:'escape'"), "{page}");
    }

    #[test]
    fn quick_panel_stays_clean_before_the_first_question() {
        let page = panel_page(&PanelPage {
            kind: PanelKind::Quick,
            target: "简体中文",
            pinned: false,
            conversation: "<p>问点什么。</p>",
        });
        assert!(
            !page.contains("<div class=\"user-bubble\">"),
            "空问题不该画空气泡：{page}"
        );
    }

    #[test]
    fn settings_page_has_separate_sync_and_update_actions() {
        let page = settings_page(&SettingsPage {
            providers: &[],
            default_model: None,
            page_token: 1,
            language: "简体中文",
            source_language: "auto",
            quick_hotkey: "Ctrl+F1",
            restore_minutes: 3,
            launch_at_login: false,
            active_hotkey: Some("Ctrl+F1"),
            tavily_api_key: "",
            theme: "system",
            webdav_state: "{}",
            update_state: r#"{"message":"</script><script>alert(1)</script>"}"#,
            status: "",
            memories: &[], memory_error: "",
            memory_semantic: "",
        });
        for id in ["model", "language", "appearance", "keys", "sync", "update"] {
            assert!(page.contains(&format!("data-page=\"{id}\"")), "缺少 {id}");
        }
        assert!(page.contains("appearance:'外观'"), "标题映射缺少外观页");
        assert!(page.contains(r#"data-field="theme""#));
        for (value, label) in [("light", "浅色"), ("dark", "深色"), ("system", "跟随系统")] {
            assert!(page.contains(&format!(r#"<option value="{value}""#)), "缺少主题选项 {value}");
            assert!(page.contains(label), "缺少主题选项文案 {label}");
        }
        assert!(
            page.contains(r#"<option value="system" selected>跟随系统</option>"#),
            "默认应选中跟随系统"
        );
        assert!(page.contains("data-action=\"save\""));
        assert!(page.contains(r#"<select id="default-model""#));
        assert!(page.contains(r#"data-action="provider-add""#));
        assert!(!page.contains("data-field=\"endpoint\""));
        assert!(!page.contains("quick_disable_thinking"));
        assert!(!page.contains("快捷功能禁用思考"));
        assert!(page.contains(r#"data-probe="vision""#));
        assert!(page.contains(r#"data-field="restore_minutes""#));
        assert!(page.contains(r#"data-field="launch_at_login""#));
        assert!(!page.contains(r#"data-field="launch_at_login" checked"#));
        assert!(!page.contains(r#"data-field="reasoning""#));
        assert!(!page.contains(r#"data-field="provider_params""#));
        assert!(page.contains("data-field=\"tavily_api_key\""));
        assert!(page.contains("id=\"dav-url\""));
        assert!(page.contains("data-action=\"webdav-save\""));
        assert!(page.contains("var previousChoices=selectedChoices();"), "同步状态刷新前要先保留冲突选择");
        assert!(page.contains("if(previousChoices[conflict.path]===choice[0]){ radio.checked=true; }"));
        assert!(page.contains("if(name==='webdav-now'){"), "立即同步也要提交当前已选的冲突处理");
        assert!(page.contains("post({kind:name,choices:selectedChoices()});"));
        assert!(page.contains("data-action=\"probe\" data-probe=\"dav\""));
        assert!(page.contains("data-probe-status=\"dav\""));
        assert!(page.contains("kind:'probe',probe:'dav'"));
        assert!(page.contains("填写目录地址"));
        // 填进来的是目录地址，不然用户会以为自己漏填了文件名。
        assert!(page.contains("replace(/settings\\.json$/,'')"));
        assert!(page.contains(r#"id="update-auto" type="checkbox" role="switch""#));
        assert!(page.contains(r#"id="update-dialog" aria-labelledby="update-title" aria-describedby="update-detail""#));
        assert!(page.contains(r#"value="dismiss" autofocus"#));
        assert!(page.contains(r#"data-action="update-check""#));
        assert!(page.contains(r"\u003c/script\u003e\u003cscript\u003ealert(1)\u003c/script\u003e"));
        assert!(!page.contains("<script>alert(1)</script>"));
    }

    #[test]
    fn settings_page_marks_the_login_launch_switch_when_it_is_on() {
        let page = settings_page(&SettingsPage {
            providers: &[],
            default_model: None,
            page_token: 1,
            language: "简体中文",
            source_language: "auto",
            quick_hotkey: "Ctrl+F1",
            restore_minutes: 0,
            launch_at_login: true,
            active_hotkey: None,
            tavily_api_key: "",
            theme: "system",
            webdav_state: "{}",
            update_state: "{}",
            status: "",
            memories: &[], memory_error: "",
            memory_semantic: "",
        });
        assert!(page.contains("<h2>启动</h2>"));
        assert!(page.contains(r#"role="switch" data-field="launch_at_login" checked"#));
    }

    #[test]
    fn panel_page_lets_the_window_be_dragged_larger() {
        let page = panel_page(&PanelPage {
            kind: PanelKind::Translate,
            target: "简体中文",
            pinned: false,
            conversation: "",
        });
        // 无边框窗口没有系统边框，边缘拖拽要在页面里接住并回报尺寸。
        assert!(page.contains("pointerdown"), "{page}");
        assert!(page.contains("kind:'resize'"), "{page}");
        assert!(page.contains("left:!!edge.left"), "{page}");
        assert!(page.contains("nwse-resize"), "{page}");
    }

    #[test]
    fn toolbar_marks_search_unavailable_and_keeps_the_other_actions() {
        let page = toolbar_page(false);
        for action in ["translate", "explain", "hide"] {
            assert!(
                page.contains(&format!("data-action=\"{action}\"")),
                "工具条缺少 {action}"
            );
        }
        for label in ["翻译", "搜索", "解释"] {
            assert!(page.contains(label), "工具条缺少文案 {label}");
        }
        assert!(page.contains(r#"disabled aria-label="联网搜索""#));
        assert!(page.contains("selection-bar"), "工具条要用原型里的类名");
        assert!(page.contains("kind:'bar'"), "工具条动作要带独立的消息类型");
        assert!(!page.contains("id=\"titlebar\""), "工具条没有标题条");
    }

    #[test]
    fn translate_button_is_plain_until_hovered() {
        let page = toolbar_page(false);
        assert!(
            page.contains(r#"class="btn " type="button" data-action="translate""#),
            "翻译按钮不该默认带 soft 底色，只在悬浮时才亮"
        );
    }

    #[test]
    fn icon_falls_back_instead_of_rendering_nothing() {
        assert!(icon("no-such-icon").contains("<svg"));
        assert!(icon("gear").contains("<circle"));
    }

    #[test]
    fn floating_windows_leave_their_background_to_native_acrylic() {
        let transparent_body = [
            "body:has(> .panel-page), body:has(> .selection-bar) { background: transparent; }",
        ]
        .concat();
        assert!(
            CSS.contains(&transparent_body),
            "浮窗页面不能铺满不透明底色，否则系统模糊会被盖住"
        );
        assert!(
            CSS.contains("--float-glass:"),
            "浮窗需要独立于普通卡片的轻薄半透明染色层"
        );
        assert!(
            CSS.matches("background: var(--float-glass);").count() >= 2,
            "小窗和划词工具条都要使用浮窗染色层"
        );
    }

    #[test]
    fn motion_system_has_distinct_enter_exit_and_reduced_motion_layers() {
        for rule in [
            "--ease-enter: cubic-bezier(.16, 1, .3, 1);",
            "--ease-exit: cubic-bezier(.4, 0, 1, 1);",
            "--dur-enter: 260ms;",
            "--dur-exit: 170ms;",
            "@keyframes composer-float",
            "@keyframes page-arrive",
            "@keyframes dialog-out",
            "@keyframes welcome-ghost-out",
            ".dialog-ghost",
            ".dialog-scrim-ghost",
            ".compose-shell-ghost",
        ] {
            assert!(CSS.contains(rule), "分层动效系统缺少 {rule}");
        }
        let reduced = CSS
            .split("@media (prefers-reduced-motion: reduce)")
            .nth(1)
            .expect("需要 reduced-motion 分支");
        assert!(
            reduced.contains(".dialog-ghost") && reduced.contains(".welcome-ghost"),
            "关闭与迁移的临时浮层也必须尊重 reduced-motion"
        );
    }

    #[test]
    fn every_disclosure_uses_the_shared_non_linear_height_transition() {
        // 所有 <details>（工作流、思考过程、搜索来源、翻译原文……）都靠这两条无类名规则做开合动画。
        for rule in [
            "details { interpolate-size: allow-keywords; }",
            "details::details-content {",
            "block-size: 0;",
            "content-visibility: hidden;",
            "transition: block-size var(--dur-3) var(--ease-exit), content-visibility var(--dur-3) allow-discrete;",
            "transition-behavior: allow-discrete;",
            "details[open]::details-content {",
            "block-size: auto;",
            "content-visibility: visible;",
            "transition: block-size var(--dur-4) var(--ease-enter), content-visibility var(--dur-4) allow-discrete;",
        ] {
            assert!(CSS.contains(rule), "折叠动效缺少 {rule}");
        }
        let start = CSS.find("details::details-content {").expect("应有折叠内容盒规则");
        let end = start + CSS[start..].find('}').expect("折叠规则应闭合");
        assert!(
            !CSS[start..end].contains('.'),
            "折叠规则必须对所有 details 生效，不能限定某一类折叠块"
        );
        let reduced = CSS
            .split("@media (prefers-reduced-motion: reduce)")
            .nth(1)
            .expect("需要 reduced-motion 分支");
        assert!(
            reduced.contains("details::details-content { transition: none !important; }"),
            "减少动态效果时折叠块必须瞬时开合"
        );
    }

    #[test]
    fn reply_copy_button_metrics_apply_without_a_sources_toolbar() {
        // 尺寸写在基础规则上，来源工具栏只负责定位；翻译、解释卡片才能和搜索用同一个按钮。
        let css = CSS.replace("\r\n", "\n");
        let start = css.find("\n.copy-reply {").expect("应有复制按钮的基础规则");
        let end = start + css[start..].find('}').expect("基础规则应闭合");
        let rule = &css[start..end];
        for marker in ["min-width: 72px;", "min-height: 32px;", "padding: 4px 8px;", "font-size: 12px;"] {
            assert!(rule.contains(marker), "复制按钮基础规则缺少 {marker}");
        }
        assert!(!rule.contains("grid-area"), "定位不应写进基础规则");
        assert!(css.contains(".response-toolbar-sources .copy-reply {\n  grid-area: 1 / 2;"));
    }

    #[test]
    fn full_and_settings_motion_keep_state_changes_synchronous() {
        for hook in [
            "window.replayMotion",
            "window.snapshotDialog",
            "window.updateNotice",
            "compose-shell-ghost",
            "is-switching",
            "is-page-arriving",
            "deleteDialog.addEventListener('cancel'",
        ] {
            assert!(
                CHAT_SCRIPT.contains(hook)
                    || SETTINGS_SCRIPT.contains(hook)
                    || COMMON_SCRIPT.contains(hook),
                "动效钩子缺少 {hook}"
            );
        }
        assert!(
            CHAT_SCRIPT.contains("before=composeShell.getBoundingClientRect()"),
            "输入区必须用同步 FLIP 快照，不能延迟真实布局"
        );
        assert!(
            !CHAT_SCRIPT.contains("await ") && !SETTINGS_SCRIPT.contains("await "),
            "动效不能把会话或设置状态改成异步"
        );
    }

    fn model_state_settings(
        providers: Vec<crate::settings::Provider>,
        default_model: Option<crate::settings::ModelRef>,
    ) -> crate::settings::Settings {
        let mut settings = crate::settings::Settings {
            providers,
            default_model,
            ..crate::settings::Settings::default()
        };
        settings.normalize();
        settings
    }

    fn provider(id: &str, name: &str, endpoint: &str, models: &[&str]) -> crate::settings::Provider {
        crate::settings::Provider {
            id: id.to_owned(),
            name: name.to_owned(),
            endpoint: endpoint.to_owned(),
            api_key: "sk-test".to_owned(),
            created_at: 1,
            models: models
                .iter()
                .map(|id| crate::settings::ProviderModel {
                    id: (*id).to_owned(),
                    added_at: 1,
                 ..Default::default() })
                .collect(),
        }
    }

    fn model_ref(provider_id: &str, model_id: &str) -> crate::settings::ModelRef {
        crate::settings::ModelRef {
            provider_id: provider_id.to_owned(),
            model_id: model_id.to_owned(),
        }
    }

    #[test]
    fn model_state_lists_models_with_provider_labels_and_disambiguates_duplicate_names() {
        let settings = model_state_settings(
            vec![
                provider("p-a", "gateway", "https://api.a.com/v1", &["m1"]),
                provider("p-b", "gateway", "https://api.b.com/v1", &["m1"]),
            ],
            Some(model_ref("p-a", "m1")),
        );
        let state = model_state(&settings, None);
        assert_eq!(state.models.len(), 2);
        assert!(state.models.iter().all(|m| m.label.contains("api.a.com") || m.label.contains("api.b.com")));
        assert_eq!(state.selected.as_ref().map(|c| (c.provider_id.as_str(), c.model_id.as_str())), Some(("p-a", "m1")));
        assert!(!state.pinned);
        assert!(!state.fallback);
        assert_eq!(state.hint, "");

        let unique = model_state_settings(
            vec![provider("p-a", "甲", "https://api.a.com/v1", &["m1"])],
            Some(model_ref("p-a", "m1")),
        );
        let state = model_state(&unique, None);
        assert_eq!(state.models[0].label, "甲 · m1");
    }

    #[test]
    fn model_state_pin_selects_it_and_missing_pin_falls_back_to_default_with_hint() {
        let settings = model_state_settings(
            vec![
                provider("p-a", "甲", "https://api.a.com/v1", &["m1"]),
                provider("p-b", "乙", "https://api.b.com/v1", &["m2"]),
            ],
            Some(model_ref("p-a", "m1")),
        );
        let pinned = model_state(&settings, Some(&model_ref("p-b", "m2")));
        assert_eq!(pinned.selected.as_ref().map(|c| (c.provider_id.as_str(), c.model_id.as_str())), Some(("p-b", "m2")));
        assert!(pinned.pinned);
        assert!(!pinned.fallback);
        assert_eq!(pinned.hint, "");

        let missing = model_state(&settings, Some(&model_ref("p-gone", "m-gone")));
        assert_eq!(missing.selected.as_ref().map(|c| (c.provider_id.as_str(), c.model_id.as_str())), Some(("p-a", "m1")));
        assert!(!missing.pinned);
        assert!(missing.fallback);
        assert_eq!(missing.hint, "本会话所选模型已被删除，当前使用默认模型。");
    }

    #[test]
    fn model_state_without_models_has_empty_selection_and_hint() {
        let settings = model_state_settings(Vec::new(), None);
        let state = model_state(&settings, None);
        assert!(state.models.is_empty());
        assert!(state.selected.is_none());
        assert!(state.hint.contains("还没有可用的默认模型"));

        let settings = model_state_settings(
            vec![provider("p-a", "甲", "https://api.a.com/v1", &["m1"])],
            Some(model_ref("p-a", "m1")),
        );
        let missing = model_state(&settings, Some(&model_ref("p-gone", "m-gone")));
        assert_eq!(missing.hint, "本会话所选模型已被删除，当前使用默认模型。");
    }

    #[test]
    fn model_state_json_escapes_html_script_breakout() {
        let settings = model_state_settings(
            vec![provider(
                "p-a",
                "</script><img src=x onerror=1>",
                "https://api.a.com/v1",
                &["a<b>&c"],
            )],
            Some(model_ref("p-a", "a<b>&c")),
        );
        let json = model_state_json(&settings, None);
        assert!(!json.contains("</script>"), "{json}");
        assert!(json.contains("\\u003c/script\\u003e"), "{json}");
        let state: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(state["models"][0]["model_id"], "a<b>&c");
    }

    #[test]
    fn chat_page_has_model_select_and_initial_state_script() {
        let page = chat_page(&ChatPage {
            model_state: r#"{"models":[],"selected":null,"pinned":false,"fallback":false,"hint":""}"#,
            history: "",
            title: "会话",
            conversation: "",
            hint: "",
        });
        assert!(page.contains(r#"<select class="model-select" id="model-select""#), "{page}");
        assert!(!page.contains(r#"id="model""#), "{page}");
        assert!(!page.contains("window.setModel("), "{page}");
        assert!(page.contains(r#"<script type="application/json" id="model-initial">"#), "{page}");
        assert!(page.contains("window.setModelState=function"), "{page}");
    }

    #[test]
    fn attachment_picker_allows_the_documented_total_size() {
        assert!(COMMON_SCRIPT.contains("byteBudget:20971520-files.reduce"), "附件总预算应与 20 MiB 的产品口径一致");
        assert!(!COMMON_SCRIPT.contains("byteBudget:8388608-files.reduce"), "选择器不应再按旧的 8 MiB 拦截");
    }

    #[test]
    fn chat_script_posts_model_choice_and_disables_while_running() {
        assert!(CHAT_SCRIPT.contains("post({kind:'model',provider_id:"), "{}", "CHAT_SCRIPT 必须提交模型选择");
        assert!(CHAT_SCRIPT.contains("modelSelect.disabled=running"), "{}", "生成中必须禁用模型下拉");
        assert!(CHAT_SCRIPT.contains("document.getElementById('model-initial')"));
    }

    #[test]
    fn settings_page_renders_provider_management_and_default_model_select() {
        let page = settings_page(&settings_page_fixture());
        assert!(page.contains(r#"<select id="default-model""#), "{page}");
        assert!(page.contains(r#"data-action="provider-add""#), "{page}");
        assert!(page.contains(r#"id="provider-cards""#), "{page}");
        assert!(page.contains(r#"id="providers-initial""#), "{page}");
        assert!(!page.contains(r#"data-field="endpoint""#));
        assert!(!page.contains(r#"data-field="model""#));
        assert!(page.contains(r#"data-probe="model""#));
        assert!(page.contains(r#"data-probe="vision""#));
    }

    #[test]
    fn provider_settings_reuse_global_components() {
        let page = settings_page(&settings_page_fixture());
        assert!(page.contains(r#"<label class="field"><div>默认模型<small>"#), "{page}");
        assert!(page.contains(r#"<span class="select-wrap"><select id="default-model""#), "{page}");
        assert!(!page.contains(r#"class="hint""#), "{page}");
        for class in ["settings-section", "field", "field-control", "probe-row", "settings-info", "check-wrap"] {
            assert!(SETTINGS_SCRIPT.contains(class), "供应商界面应复用全局 {class}");
        }
        for legacy in ["provider-card", "provider-toolbar", "provider-field", "provider-actions", "candidate-row", "model-row", "model-id", "provider-error", "provider-fetch-result", "provider-models"] {
            assert!(!SETTINGS_SCRIPT.contains(&format!("className='{legacy}'")), "供应商界面不应保留自定义 {legacy}");
            assert!(!CSS.contains(&format!(".{legacy} ")) && !CSS.contains(&format!(".{legacy}{{")), "全局样式不应保留自定义 .{legacy}");
        }
    }

    #[test]
    fn settings_page_embeds_initial_draft_json_escaped() {
        use crate::settings::{Provider, ProviderModel};
        let mut settings = Settings::default();
        settings.providers = vec![Provider {
            id: "p-1".to_owned(),
            name: "</script><img src=x onerror=1>".to_owned(),
            endpoint: "https://a/v1".to_owned(),
            api_key: "k".to_owned(),
            created_at: 1,
            models: vec![ProviderModel { id: "a<b>&c".to_owned(), added_at: 1, ..Default::default() }],
        }];
        settings.default_model = Some(ModelRef {
            provider_id: "p-1".to_owned(),
            model_id: "a<b>&c".to_owned(),
        });
        settings.normalize();
        let page = settings_page(&SettingsPage {
            providers: &settings.providers,
            default_model: settings.default_model.as_ref(),
            page_token: 7,
            ..settings_page_fixture()
        });
        assert!(!page.contains("</script><img"), "{page}");
        assert!(page.contains("\\u003c/script\\u003e"), "{page}");
        let marker = r#"<script type="application/json" id="providers-initial">"#;
        let start = page.find(marker).expect("缺少供应商初始 JSON") + marker.len();
        let end = start + page[start..].find("</script>").expect("初始 JSON 未闭合");
        let parsed: serde_json::Value = serde_json::from_str(&page[start..end]).unwrap();
        assert_eq!(parsed["page_token"], 7);
        assert_eq!(parsed["default_model"], serde_json::json!({"provider_id":"p-1","model_id":"a<b>&c"}));
        assert_eq!(parsed["providers"][0]["name"], "</script><img src=x onerror=1>");
        assert_eq!(parsed["providers"][0]["models"][0]["id"], "a<b>&c");
    }

    #[test]
    fn settings_script_handles_provider_cards_candidates_and_result_callback() {
        assert!(SETTINGS_SCRIPT.contains("window.onProviderModels=function"), "{}", "缺少模型拉取回调");
        assert!(SETTINGS_SCRIPT.contains("'provider-fetch'"), "{}", "缺少 provider-fetch 提交");
        assert!(SETTINGS_SCRIPT.contains("picker-add") && SETTINGS_SCRIPT.contains("confirmPicker"), "{}", "缺少模型选择弹窗的添加操作");
        assert!(SETTINGS_SCRIPT.contains("post({kind:'provider-fetch'"), "{}", "缺少模型拉取请求");
        assert!(SETTINGS_SCRIPT.contains("window.applyProviderSettings=function"), "{}", "缺少后台更新应用");
        assert!(SETTINGS_SCRIPT.contains("provider-add") && SETTINGS_SCRIPT.contains("model-delete"), "{}", "缺少供应商/模型操作");
    }

    #[test]
    fn provider_model_picker_is_dialog_not_inline_candidate_wall() {
        let page = settings_page(&settings_page_fixture());
        for needle in [
            r#"<dialog class="confirm-dialog model-picker" id="model-picker""#,
            r#"id="picker-search""#,
            r#"id="picker-list""#,
            r#"id="picker-count""#,
            r#"id="picker-add""#,
            r#"id="picker-cancel""#,
            r#"id="picker-all""#,
            r#"id="picker-invert""#,
        ] {
            assert!(page.contains(needle), "缺少 {needle}");
        }
        for js in [
            "function openPicker(providerId)",
            "function renderPickerList(resetScroll)",
            "function confirmPicker()",
            "window.onProviderModels=function",
            "picker.items.forEach(function(id)",
            "existing[id]",
            "visiblePickerItems()",
            "providerSummaryText(p)",
            "className='settings-section provider-card'",
            "provider-editor",
            "provider-models-list",
        ] {
            assert!(SETTINGS_SCRIPT.contains(js), "缺少 {js}");
        }
        assert!(!SETTINGS_SCRIPT.contains("p.selectedCandidates"), "选择状态应属于弹窗，不写入供应商草稿");
        assert!(SETTINGS_SCRIPT.contains("pickerDialog.showModal()"), "候选应通过模态对话框展示");
        assert!(!SETTINGS_SCRIPT.contains("className='candidate-row'"), "候选不应回退为内联列表");
        assert!(CSS.contains(".model-picker-list {"), "缺少弹窗列表全局组件样式");
        assert!(CSS.contains("max-height: min(46vh, 420px)"), "弹窗列表应有界滚动");
        assert!(CSS.contains("grid-template-columns: repeat(2, minmax(0, 1fr))"), "候选应为两列网格");
        assert!(CSS.contains(".provider-summary {") && CSS.contains(".provider-models-list {"), "缺少供应商摘要/已添加模型全局组件样式");
        assert!(page.contains(r#"class="btn soft" type="button" data-action="provider-add""#), "添加供应商应为次要按钮");
    }

    #[test]
    fn provider_delete_uses_in_app_confirmation_dialog() {
        let page = settings_page(&settings_page_fixture());
        for needle in [
            r#"<dialog class="confirm-dialog" id="provider-delete-dialog""#,
            r#"id="provider-delete-title""#,
            r#"id="provider-delete-detail""#,
            r#"class="btn destructive" type="submit" value="delete""#,
        ] {
            assert!(page.contains(needle), "缺少 {needle}");
        }
        assert!(SETTINGS_SCRIPT.contains("providerDeleteDialog.showModal()"), "供应商删除应使用应用内模态确认");
        assert!(SETTINGS_SCRIPT.contains("providerDeleteDetail.textContent=detail"), "删除说明必须用 textContent 写入");
        assert!(SETTINGS_SCRIPT.contains("providerDeleteDialog.addEventListener('close'"), "关闭确认框后应处理结果");
        assert!(!SETTINGS_SCRIPT.contains("window.confirm("), "设置页不应再使用浏览器原生确认框");
        for script in [COMMON_SCRIPT, CHAT_SCRIPT, PANEL_SCRIPT, TOOLBAR_SCRIPT, SETTINGS_SCRIPT] {
            for banned in ["confirm(", "alert(", "prompt("] {
                assert!(!script.contains(banned), "界面脚本不应调用浏览器原生对话框 {banned}");
            }
        }
    }

    #[test]
    fn settings_script_posts_full_draft_on_save_and_probe() {
        assert!(SETTINGS_SCRIPT.contains("if(name==='save'||name==='probe')"));
        assert!(SETTINGS_SCRIPT.contains("kind:name"));
        assert!(SETTINGS_SCRIPT.contains("fields.probe=action.dataset.probe"));
        assert!(SETTINGS_SCRIPT.contains("fields.providers=payload.providers"));
        assert!(SETTINGS_SCRIPT.contains("fields.default_model=payload.default_model"));
        assert!(!SETTINGS_SCRIPT.contains("page_token=pageToken"), "检测请求不能引用已不存在的 pageToken，否则点击会在发消息前抛 ReferenceError。");
        assert!(SETTINGS_SCRIPT.contains("window.setProbeStatus"));
        assert!(SETTINGS_SCRIPT.contains("window.setStatus"));
    }

    #[test]
    fn settings_script_commits_draft_after_successful_save() {
        assert!(SETTINGS_SCRIPT.contains("window.providerDraftSaved=function"));
    }

    #[test]
    fn settings_script_discards_results_when_provider_fields_changed() {
        assert!(SETTINGS_SCRIPT.contains("pendingFetches"));
        assert!(SETTINGS_SCRIPT.contains("providerSnapshotMatches"));
        assert!(SETTINGS_SCRIPT.contains("p.endpoint===request.endpoint"));
    }

    #[test]
    fn settings_script_uses_text_content_not_unescaped_html() {
        assert!(!SETTINGS_SCRIPT.contains("innerHTML"), "设置页脚本不应使用 innerHTML");
        assert!(SETTINGS_SCRIPT.contains("textContent"));
    }

    #[test]
    fn settings_script_marks_unsaved_draft_when_background_settings_arrive() {
        assert!(SETTINGS_SCRIPT.contains("hasUnsavedDraft"));
        assert!(SETTINGS_SCRIPT.contains("设置已在后台更新；当前页有未保存修改，保存将以当前页为准。"));
    }

    fn memory_fixture_memory() -> crate::memory::Memory {
        crate::memory::Memory {
            schema: crate::memory::SCHEMA,
            id: "m-0123456789ab".to_owned(),
            kind: crate::memory::Kind::Preference,
            text: "回答默认用中文 </script><script>alert(1)</script>\n第二行 & 结尾".to_owned(),
            tags: vec!["风格".to_owned(), "标签\"引号".to_owned()],
            source: Some(crate::memory::Source { session_id: "s-1".to_owned(), title: "会话 <一>".to_owned() }),
            created_at: 100,
            updated_at: 200,
            revision: 1,
            device: "aaaa0001".to_owned(),
            deleted: false,
        }
    }

    #[test]
    fn settings_page_has_a_memory_page_with_escaped_boot_data() {
        let memories = vec![memory_fixture_memory()];
        let page = settings_page(&SettingsPage {
            memories: &memories,
            memory_error: "读取失败 <b>\"引\"",
            ..settings_page_fixture()
        });
        assert!(page.contains(r#"data-setting="memory""#), "缺少记忆导航");
        assert!(page.contains("<span>记忆</span>"), "缺少记忆导航名称");
        assert!(page.contains(r#"data-page="memory""#), "缺少记忆页面");
        assert!(page.contains(r#"data-memory-error="读取失败 &lt;b&gt;&quot;引&quot;""#), "memory_error 必须作为转义后的属性值");
        assert!(SETTINGS_SCRIPT.contains("memory:'记忆'"), "标题映射缺少记忆");
        assert!(SETTINGS_SCRIPT.contains("footer.hidden=key==='sync'||key==='update'||key==='memory'"), "记忆页必须隐藏保存按钮");
        assert!(SETTINGS_SCRIPT.contains("if(key==='memory'){ post({kind:'memory-refresh'}); }"), "进入记忆页必须请求刷新");
        assert!(SETTINGS_SCRIPT.contains("if(name==='memory-delete'||name==='memory-clear'){ return; }"), "通用点击处理不得处理记忆动作");
        let marker = r#"id="memories-initial">"#;
        let start = page.find(marker).expect("缺少记忆初始 JSON") + marker.len();
        let end = start + page[start..].find("</script>").expect("初始 JSON 未闭合");
        let raw = &page[start..end];
        assert!(!raw.contains('<') && !raw.contains('&'), "初始 JSON 里不能出现裸露的 HTML 敏感字符：{raw}");
        let parsed: Vec<crate::memory::Memory> = serde_json::from_str(raw).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].id, "m-0123456789ab");
        assert_eq!(parsed[0].text, memories[0].text);
        assert_eq!(parsed[0].tags, memories[0].tags);
        assert_eq!(parsed[0].source, memories[0].source);
        // 空列表与空错误
        let page = settings_page(&SettingsPage { memories: &[], memory_error: "", ..settings_page_fixture() });
        assert!(page.contains(r#"data-memory-error="""#));
        let start = page.find(marker).unwrap() + marker.len();
        let end = start + page[start..].find("</script>").unwrap();
        assert_eq!(&page[start..end], "[]");
        // 页面不提供编辑、新增、搜索控件
        for forbidden in ["memory-search", "memory-add", "memory-edit", "data-field=\"memory"] {
            assert!(!page.contains(forbidden), "记忆页不应包含 {forbidden}");
        }
    }

    #[test]
    fn settings_page_renders_memory_semantic_status() {
        let page = settings_page(&SettingsPage {
            memory_semantic: "语义检索：已启用（本地模型 bge-small-zh-v1.5，离线运行，数据不出本机）。",
            ..settings_page_fixture()
        });
        assert!(page.contains(r#"<p class="settings-info" id="memory-semantic">语义检索：已启用（本地模型 bge-small-zh-v1.5，离线运行，数据不出本机）。</p>"#), "设置页应显示语义检索状态行");
        assert!(page.contains(r#"data-page="memory""#));
    }

    #[test]
    fn settings_page_escapes_memory_semantic_status() {
        let page = settings_page(&SettingsPage {
            memory_semantic: "语义检索不可用：<b>\"引\" & 'x'。当前仅使用关键词检索。",
            ..settings_page_fixture()
        });
        assert!(page.contains(r#"<p class="settings-info" id="memory-semantic">语义检索不可用：&lt;b&gt;&quot;引&quot; &amp; &#39;x&#39;。当前仅使用关键词检索。</p>"#), "状态文案必须转义：{page}");
        assert!(!page.contains(r#"id="memory-semantic">语义检索不可用：<b>"#), "不得原样注入 <b>");
    }

    #[test]
    fn settings_page_shows_pending_semantic_status_in_default_fixture() {
        let page = settings_page(&SettingsPage {
            memory_semantic: &crate::memory_semantic::format_status(&crate::memory_semantic::Status::Pending),
            ..settings_page_fixture()
        });
        assert!(page.contains(r#"<p class="settings-info" id="memory-semantic">语义检索：本地模型 bge-small-zh-v1.5 将在首次检索时启用（离线运行，数据不出本机）。</p>"#));
    }

    #[test]
    fn memory_page_uses_text_content_an_in_page_dialog_and_memory_styles() {
        for needle in [
            "window.applyMemories=function",
            "window.setMemoryStatus=function",
            "document.getElementById('memories-initial')",
            "body.textContent=item.text",
            "chip.textContent='#'+tag",
            "remove.dataset.id=item.id",
            "remove.dataset.action='memory-delete'",
            "head.append(kind,time,remove)",
            "card.append(head,body)",
            "list.append(card)",
            "dialog.showModal()",
            "dialog.addEventListener('close'",
            "dialog.returnValue!=='confirm'",
            "post({kind:'memory-delete',id:target.id})",
            "post({kind:'memory-clear'})",
            "清空全部记忆？",
            "删除这条记忆？",
            "所有设备上的这条记忆都会删除，无法恢复。",
            "'将删除全部 '+items.length+' 条记忆；下次同步成功时，其它设备上已同步的记忆也会一并删除（以那次同步开始时可见的为准）。无法恢复。'",
            "'本机没有记忆；下次同步成功时，其它设备上已同步的记忆会被删除（以那次同步开始时可见的为准）。无法恢复。'",
            "clear.disabled=busy||!!loadError",
            "empty.hidden=items.length>0||!!loadError",
            "items=Array.isArray(next)?next:[]",
            "loadError=typeof error==='string'?error:''",
            "window.applyMemories(initial,(page&&page.dataset.memoryError)||'')",
        ] {
            assert!(MEMORY_SCRIPT.contains(needle), "记忆脚本缺少 {needle}");
        }
        for forbidden in [
            "innerHTML", "outerHTML", "insertAdjacentHTML", "document.write",
            ".confirm(", ".alert(", ".prompt(", "await ", "onclick=",
        ] {
            assert!(!MEMORY_SCRIPT.contains(forbidden), "记忆脚本不应出现 {forbidden}");
        }
        let page = settings_page(&settings_page_fixture());
        assert!(page.contains(r#"id="memory-dialog""#) && page.contains(r#"id="memory-title""#) && page.contains(r#"id="memory-detail""#));
        assert!(page.contains(r#"id="memory-confirm""#));
        assert!(page.contains(r#"id="memory-clear">清空全部记忆</button>"#));
        assert!(page.contains(r#"id="memory-empty" hidden>还没有记忆。"#));
        assert!(CSS.contains(".memory-toolbar {") && CSS.contains(".memory-card {") && CSS.contains(".memory-list {"));
        assert!(CSS.contains(".memory-text { margin: 0; color: var(--ink); white-space: pre-wrap; overflow-wrap: anywhere; }"));
        for class in [".memory-kind {", ".memory-time {", ".memory-tag {", ".memory-tags {", ".memory-head {"] {
            assert!(CSS.contains(class), "缺少记忆样式 {class}");
        }
    }

    #[test]
    fn script_literal_escapes_script_breakers_quotes_newlines_and_unicode_separators() {
        let raw = "</script><b>&\"'\\\n\u{2028}\u{2029}😀";
        let literal = script_literal(raw);
        for needle in ["\\u003c/script\\u003e", "\\u0026", "\\u2028", "\\u2029"] {
            assert!(literal.contains(needle), "script_literal 缺少转义 {needle}：{literal}");
        }
        assert!(!literal.contains('<') && !literal.contains('>') && !literal.contains('&'), "{literal}");
        assert!(!literal.contains('\u{2028}') && !literal.contains('\u{2029}'), "{literal}");
        assert!(literal.contains("\\\"") && literal.contains("\\n") && literal.contains("\\\\"), "引号/换行/反斜杠必须按 JSON 转义：{literal}");
        assert!(literal.contains('😀'), "emoji 应原样保留为合法 UTF-8：{literal}");
        let decoded: String = serde_json::from_str(&literal).unwrap();
        assert_eq!(decoded, raw);
        assert_eq!(script_literal(&Option::<String>::None), "null");
    }

    #[test]
    fn apply_memories_clears_stale_status_without_error_and_still_reports_error() {
        let start = MEMORY_SCRIPT.find("window.applyMemories=function(next,error){").expect("缺少 applyMemories");
        let body = &MEMORY_SCRIPT[start..];
        let end = body.find("\n  };").expect("applyMemories 未闭合");
        let body = &body[..end];
        let order = [
            "items=Array.isArray(next)?next:[];",
            "loadError=typeof error==='string'?error:'';",
            "busy=false;",
            "render();",
            "if(loadError){ window.setMemoryStatus?.('error',loadError); } else { window.setMemoryStatus?.('', ''); }",
        ];
        let mut at = 0usize;
        for needle in order {
            let found = body[at..].find(needle).unwrap_or_else(|| panic!("applyMemories 缺少或顺序错误：{needle}\n{body}"));
            at += found + needle.len();
        }
        // 无错误分支调用 setMemoryStatus('', '')：类名复位为 status、文本为空，并重算禁用态。
        let setter_start = MEMORY_SCRIPT.find("window.setMemoryStatus=function(tone,text){").expect("缺少 setMemoryStatus");
        let setter = &MEMORY_SCRIPT[setter_start..];
        let setter_end = setter.find("\n  };").expect("setMemoryStatus 未闭合");
        let setter = &setter[..setter_end];
        let setter_order = [
            "status.className='status'+(tone?' '+tone:'');",
            "status.textContent=text||'';",
            "busy=false;",
            "updateControls();",
        ];
        let mut at = 0usize;
        for needle in setter_order {
            let found = setter[at..].find(needle).unwrap_or_else(|| panic!("setMemoryStatus 缺少或顺序错误：{needle}\n{setter}"));
            at += found + needle.len();
        }
        assert!(MEMORY_SCRIPT.contains("function updateControls(){ clear.disabled=busy||!!loadError; }"), "禁用态必须按 busy||!!loadError 重算");
    }
}
