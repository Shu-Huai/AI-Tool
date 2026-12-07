//! 桌面界面的页面生成。
//!
//! 页面按 `docs/ui-prototype/` 的稿子拼出来：完整窗口、小窗、设置三套外壳，
//! 复用原型里的类名与视觉令牌（见 `assets/ui.css`）。这一层是纯函数，
//! 结构和文案能在普通单测里钉住；窗口、IPC、WebView 由各自模块负责。

use crate::render::escape;

/// 界面样式表。编译期嵌进二进制，运行时不依赖仓库目录。
pub const CSS: &str = include_str!("../assets/ui.css");

/// 小窗的初始逻辑尺寸：原型里浮窗宽 468。
pub const PANEL_SIZE: (i32, i32) = (468, 600);

/// 划词工具条的逻辑尺寸：原型浮条高 48，量出来约 296 宽。
pub const BAR_SIZE: (i32, i32) = (296, 48);

const ICONS: &[(&str, &str)] = &[
    ("plus", r#"<path d="M12 5v14M5 12h14"/>"#),
    ("find", r#"<circle cx="10.8" cy="10.8" r="5.6"/><path d="m15 15 4 4"/>"#),
    ("chat", r#"<path d="M19 14a3 3 0 0 1-3 3H9l-4 3V7a2 2 0 0 1 2-2h10a2 2 0 0 1 2 2z"/>"#),
    ("arrow", r#"<path d="M6 12h12m-5-5 5 5-5 5"/>"#),
    ("back", r#"<path d="M18 12H6m5 5-5-5 5-5"/>"#),
    ("up", r#"<path d="M12 18V6m-5 5 5-5 5 5"/>"#),
    ("stop", r#"<rect x="7" y="7" width="10" height="10" rx="1.5"/>"#),
    ("open", r#"<path d="M13 5h6v6m0-6-8 8m6 0v5a1 1 0 0 1-1 1H6a1 1 0 0 1-1-1V8a1 1 0 0 1 1-1h5"/>"#),
    ("copy", r#"<rect x="8" y="8" width="11" height="11" rx="2"/><path d="M15 8V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v7a2 2 0 0 0 2 2h2"/>"#),
    ("pin", r#"<path d="m15 3 6 6-2 2-2-1-4 4v3l-2 2-7-7 2-2h3l4-4-1-2zm-7 13-5 5"/>"#),
    ("close", r#"<path d="m6 6 12 12M18 6 6 18"/>"#),
    ("min", r#"<path d="M6 12h12"/>"#),
    ("max", r#"<rect x="6" y="6" width="12" height="12" rx="1"/>"#),
    ("gear", r#"<circle cx="12" cy="12" r="3"/><path d="m10 4 4 0 .6 2 2 .9 2-.7 2 3.4-1.5 1.5v2l1.5 1.5-2 3.4-2-.7-2 .9-.6 2h-4l-.6-2-2-.9-2 .7-2-3.4 1.5-1.5v-2L3.4 9.6l2-3.4 2 .7 2-.9z"/>"#),
    ("clip", r#"<path d="m20 11-8 8a4.2 4.2 0 0 1-6-6l9-9a2.8 2.8 0 1 1 4 4l-9 9a1.4 1.4 0 0 1-2-2l8-8"/>"#),
    ("globe", r#"<circle cx="12" cy="12" r="8"/><path d="M4 12h16M12 4c3 2 3 14 0 16-3-2-3-14 0-16z"/>"#),
    ("language", r#"<path d="M3 6h11M8.5 3v3m3 0C11 11 7 14 4 15m2-6c1.3 2.5 3.1 4 5.6 5m.4 6 4-10 4 10m-6.5-3h5"/>"#),
    ("book", r#"<path d="M5 5h5a2 2 0 0 1 2 2v12a3 3 0 0 0-2-1H5zm14 0h-5a2 2 0 0 0-2 2v12a3 3 0 0 1 2-1h5z"/>"#),
    ("terminal", r#"<rect x="4" y="5" width="16" height="14" rx="2"/><path d="m8 9 3 3-3 3m4 0h4"/>"#),
    ("keyboard", r#"<rect x="3.5" y="6" width="17" height="12" rx="2"/><path d="M7 10h1m3 0h1m3 0h1m-8 4h8"/>"#),
    ("sync", r#"<path d="M19 10a7 7 0 0 0-12-4L4 9m0-4v4h4m-3 5a7 7 0 0 0 12 4l3-3m0 4v-4h-4"/>"#),
    ("check", r#"<path d="m5 12 4 4L19 6"/>"#),
    ("eye", r#"<path d="M2 12s3.5-6 10-6 10 6 10 6-3.5 6-10 6S2 12 2 12z"/><circle cx="12" cy="12" r="2.5"/>"#),
    ("folder", r#"<path d="M3 7a2 2 0 0 1 2-2h5l2 2h7a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/>"#),
    ("power", r#"<path d="M12 3v9M7 6a7 7 0 1 0 10 0"/>"#),
];

/// 一枚线性图标。名字不认识时退回对话图标，不往页面里塞空标签。
pub fn icon(name: &str) -> String {
    let body = ICONS
        .iter()
        .find(|(key, _)| *key == name)
        .map(|(_, body)| *body)
        .unwrap_or_else(|| {
            ICONS
                .iter()
                .find(|(key, _)| *key == "chat")
                .map(|(_, body)| *body)
                .unwrap()
        });
    format!(
        r#"<svg class="ico" viewBox="0 0 24 24" aria-hidden="true">{body}</svg>"#
    )
}

/// 产品标记：紫色圆角方块里一颗星。
pub fn mark() -> &'static str {
    r#"<span class="mark" aria-hidden="true"></span>"#
}

/// 给一段已经拼好的页面套上文档外壳。
pub fn shell(inner: &str, script: &str) -> String {
    format!(
        "<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\">\
         <meta name=\"color-scheme\" content=\"light\">\
         <style>{CSS}</style></head><body>{inner}<script>{script}</script></body></html>"
    )
}

/// 完整窗口的数据。
pub struct ChatPage<'a> {
    /// 顶栏右侧显示的模型名。
    pub model: &'a str,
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
    let hint = if page.hint.is_empty() {
        r#"<span id="hint" hidden></span>"#.to_owned()
    } else {
        format!(r#"<span id="hint">{}</span>"#, escape(page.hint))
    };
    let inner = format!(
        r#"<article class="app"><div class="app-body">
  <aside class="sidebar">
    <div class="side-actions">{new}{find}</div>
    <div class="history-scroll" id="history">{history}</div>
    <div class="side-footer">
      <button class="side-row" data-action="settings" type="button">{gear}<span>设置</span></button>
    </div>
  </aside>
  <section class="conversation">
    <div class="topline"><h1 id="title">{title}</h1>
      <span class="sub">模型 <span class="btn line-btn model">{model}</span></span></div>
    <div class="feed" id="content">{conversation}</div>
    <div class="compose-shell">
      <form class="composer" id="composer">
        <div class="files" id="files"></div>
        <textarea id="draft" aria-label="消息输入"></textarea>
        <div class="compose-actions">
          <div>
            <button class="icon-btn" type="button" data-action="attach" title="添加附件" aria-label="添加附件">{clip}</button>
            <button class="btn subtle" type="button" data-action="search-toggle" aria-pressed="false">{globe}搜索</button>
          </div>
          <button class="btn solid send" type="submit" aria-label="发送" title="发送">{up}</button>
        </div>
      </form>
      <div class="compose-meta"><span>Enter 发送 · Shift + Enter 换行</span>{hint}</div>
    </div>
  </section>
</div></article>"#,
        new = button("新建会话", "new", Some("plus"), "solid"),
        find = format!(
            r#"<label class="find">{icon}<input id="find-history" placeholder="搜索会话" aria-label="搜索会话"></label>"#,
            icon = icon("find")
        ),
        gear = icon("gear"),
        clip = icon("clip"),
        globe = icon("globe"),
        up = icon("up"),
        title = escape(page.title),
        model = escape(page.model),
        history = page.history,
        conversation = page.conversation,
    );
    shell(&inner, CHAT_SCRIPT)
}

/// 空对话时给一段说明，避免右栏一片空白。
pub fn welcome() -> String {
    format!(
        r#"<div class="welcome"><h2>新建会话</h2>
        <p>在下面输入问题开始聊天；左侧可以打开以前的会话，接着原来的内容继续问。</p>
        <p>选中任意应用里的文字会弹出工具条，翻译、搜索和解释的结果也都会存进左侧历史。</p></div>"#
    )
}

const CHAT_SCRIPT: &str = r#"(function(){
  var content=document.getElementById('content');
  var history=document.getElementById('history');
  var draft=document.getElementById('draft');
  var composer=document.getElementById('composer');
  function post(value){ ipc.postMessage(JSON.stringify(value)); }
  function send(){
    var text=draft.value.trim();
    if(!text){ return; }
    post({kind:'send',text:text});
    draft.value='';
    draft.focus();
  }
  composer.addEventListener('submit',function(event){ event.preventDefault(); send(); });
  draft.addEventListener('keydown',function(event){
    if(event.key==='Enter' && !event.shiftKey){ event.preventDefault(); send(); }
  });
  document.addEventListener('click',function(event){
    var item=event.target.closest('[data-history]');
    if(item){ post({kind:'open',id:item.getAttribute('data-history')}); return; }
    var action=event.target.closest('[data-action]');
    if(!action){ return; }
    var name=action.getAttribute('data-action');
    if(name==='copy'){
      var response=action.closest('.assistant-row');
      var text=response?response.querySelector('.response').innerText:'';
      if(!text){ return; }
      if(navigator.clipboard){
        navigator.clipboard.writeText(text).then(function(){
          action.innerHTML='<svg class="ico" viewBox="0 0 24 24"><path d="m5 12 4 4L19 6"/></svg>';
        },function(){ post({kind:'diagnostic',text:'复制没被系统允许'}); });
      } else {
        post({kind:'diagnostic',text:'这个窗口没有可用的剪贴板接口'});
      }
      return;
    }
    if(name==='search-toggle'){
      var pressed=action.getAttribute('aria-pressed')!=='true';
      action.setAttribute('aria-pressed',pressed?'true':'false');
      action.classList.toggle('soft',pressed);
      post({kind:'search-toggle',on:pressed});
      return;
    }
    post({kind:name});
  });
  document.getElementById('find-history').addEventListener('input',function(){
    var query=this.value.trim().toLowerCase();
    var rows=document.querySelectorAll('[data-history]');
    for(var i=0;i<rows.length;i++){
      var row=rows[i];
      row.hidden=query!==''&&row.textContent.toLowerCase().indexOf(query)<0;
    }
  });
  window.setHistory=function(html){ history.innerHTML=html; };
  window.setConversation=function(title,html){
    document.getElementById('title').textContent=title;
    content.innerHTML=html;
    content.scrollTop=content.scrollHeight;
  };
  window.setTranscript=function(html){
    content.innerHTML=html;
    content.scrollTop=content.scrollHeight;
  };
  window.setNotice=function(text){
    var node=document.getElementById('hint');
    node.textContent=text;
    node.hidden=!text;
  };
  draft.focus();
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

/// 小窗的数据。原文、目标语言、正文都由调用方给，这里只负责拼结构。
pub struct PanelPage<'a> {
    pub kind: PanelKind,
    /// 原文：翻译/搜索/解释是被选中的文字，快捷聊天是用户的问题。
    pub source: &'a str,
    /// 翻译窗当前的目标语言。
    pub target: &'a str,
    pub pinned: bool,
    /// 正文（已渲染的 HTML），流式更新时整段替换 `#content`。
    pub answer: &'a str,
}

/// 小窗：自绘标题条（拖动、置顶、继续、关闭）+ 原文 + 正文 + 追问 + 底栏。
pub fn panel_page(page: &PanelPage<'_>) -> String {
    let pinned = if page.pinned {
        r#" aria-pressed="true""#
    } else {
        ""
    };
    let body = if page.kind == PanelKind::Quick {
        if page.source.trim().is_empty() {
            String::new()
        } else {
            format!(
                r#"<div class="user-row"><div class="user-bubble">{}</div></div>"#,
                escape(page.source)
            )
        }
    } else {
        format!(
            r#"<details class="source-box" open><summary>原文</summary>{}</details>"#,
            escape(page.source)
        )
    };
    let languages = if page.kind == PanelKind::Translate {
        format!(
            r#"<div class="languages"><select aria-label="源语言" disabled><option>自动检测</option></select> <span aria-hidden="true">→</span> <select id="target" aria-label="目标语言">{}</select></div>"#,
            ["简体中文", "English", "日本語"]
                .iter()
                .map(|language| format!(
                    r#"<option{selected}>{language}</option>"#,
                    selected = if *language == page.target { " selected" } else { "" }
                ))
                .collect::<String>()
        )
    } else {
        String::new()
    };
    let footer_state = if page.pinned {
        "已置顶 · Esc 关闭"
    } else {
        "Esc 关闭"
    };
    let inner = format!(
        r#"<article class="float panel-page">
  <div class="titlebar" id="titlebar">
    <div class="windowname">{mark}<span>{title}</span></div>
    <div class="controls">
      <button class="icon-btn" type="button" title="固定窗口" aria-label="固定窗口" data-action="pin"{pinned}>{pin}</button>
      <button class="icon-btn" type="button" title="在完整窗口继续" aria-label="在完整窗口继续" data-action="continue">{open}</button>
      <button class="icon-btn" type="button" title="关闭窗口" aria-label="关闭窗口" data-action="close">{close}</button>
    </div>
  </div>
  <div class="float-body" id="float-body">
    {body}{languages}
    <div class="response" id="content">{answer}</div>
  </div>
  <form class="composer" id="composer">
    <textarea id="draft" rows="2" aria-label="追问"></textarea>
    <div class="compose-actions"><div>
      <button class="icon-btn" type="button" title="添加附件" aria-label="添加附件" data-action="attach">{clip}</button>
      <button class="btn subtle" type="button" data-action="search-toggle" aria-pressed="false">{globe}<span>搜索</span></button>
    </div><button class="btn solid send" type="submit" aria-label="发送" title="发送">{up}</button></div>
  </form>
  <footer class="float-footer"><span class="sub" id="pin-state">{footer_state}</span>
    <button class="btn soft" type="button" data-action="continue">{open}<span>在完整窗口继续</span></button></footer>
</article>"#,
        mark = mark(),
        title = page.kind.title(),
        pin = icon("pin"),
        open = icon("open"),
        close = icon("close"),
        clip = icon("clip"),
        globe = icon("globe"),
        up = icon("up"),
        body = body,
        languages = languages,
        answer = page.answer,
        footer_state = footer_state,
    );
    shell(&inner, PANEL_SCRIPT)
}

const PANEL_SCRIPT: &str = r#"(function(){
  document.addEventListener('keydown',function(event){
    if(event.key!=='Escape'){ return; }
    event.preventDefault();
    post({kind:'close'});
  });
  var draft=document.getElementById('draft');
  var content=document.getElementById('content');
  var body=document.getElementById('float-body');
  function post(value){ ipc.postMessage(JSON.stringify(value)); }
  document.getElementById('titlebar').addEventListener('mousedown',function(event){
    if(event.button!==0){ return; }
    if(event.target.closest('button')){ return; }
    post({kind:'drag'});
  });
  document.addEventListener('click',function(event){
    var action=event.target.closest('[data-action]');
    if(!action){ return; }
    var name=action.getAttribute('data-action');
    if(name==='pin'){
      var pressed=action.getAttribute('aria-pressed')!=='true';
      action.setAttribute('aria-pressed',pressed?'true':'false');
      document.getElementById('pin-state').textContent=(pressed?'已置顶 · ':'')+'Esc 关闭';
      post({kind:'pin',on:pressed});
      return;
    }
    if(name==='search-toggle'){
      var on=action.getAttribute('aria-pressed')!=='true';
      action.setAttribute('aria-pressed',on?'true':'false');
      action.classList.toggle('soft',on);
      post({kind:'search-toggle',on:on});
      return;
    }
    post({kind:name});
  });
  var composer=document.getElementById('composer');
  composer.addEventListener('submit',function(event){ event.preventDefault(); send(); });
  function send(){
    var text=draft.value.trim();
    if(!text){ return; }
    post({kind:'send',text:text});
    draft.value='';
    draft.focus();
  }
  draft.addEventListener('keydown',function(event){
    if(event.key==='Enter'&&!event.shiftKey){ event.preventDefault(); send(); }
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
  window.setAnswer=function(html){
    content.innerHTML=html;
    body.scrollTop=body.scrollHeight;
  };
  window.setPinned=function(pinned){
    var pin=document.querySelector('[data-action=pin]');
    pin.setAttribute('aria-pressed',pinned?'true':'false');
    document.getElementById('pin-state').textContent=(pinned?'已置顶 · ':'')+'Esc 关闭';
  };
  draft.focus();
})();"#;

/// 划词工具条：星标、翻译、搜索、解释、关闭。
///
/// 原型里它是一条浮在文档上的圆角条；这里的窗口无边框、大小正合这条，
/// 圆角由窗口区域裁出来，页面只负责里面的内容。
pub fn toolbar_page() -> String {
    let inner = format!(
        r#"<div class="selection-bar" aria-label="选区操作">{}{}{}{}<button class="icon-btn" type="button" data-action="hide" aria-label="关闭浮条" title="关闭浮条">{}</button></div>"#,
        mark(),
        button("翻译", "translate", Some("language"), ""),
        button("搜索", "search", Some("find"), ""),
        button("解释", "explain", Some("book"), ""),
        icon("close"),
    );
    shell(&inner, TOOLBAR_SCRIPT)
}

const TOOLBAR_SCRIPT: &str = r#"(function(){
  document.addEventListener('keydown',function(event){
    if(event.key!=='Escape'){ return; }
    event.preventDefault();
    ipc.postMessage(JSON.stringify({kind:'bar',action:'hide'}));
  });
  document.addEventListener('click',function(event){
    var action=event.target.closest('[data-action]');
    if(!action){ return; }
    ipc.postMessage(JSON.stringify({kind:'bar',action:action.getAttribute('data-action')}));
  });
})();"#;

/// 设置页的数据。模型供应商字段来自 `settings::Settings`。
pub struct SettingsPage<'a> {
    pub endpoint: &'a str,
    pub api_key: &'a str,
    pub model: &'a str,
    pub provider_params: &'a str,
    pub language: &'a str,
    /// 页面打开时显示的状态提示（例如保存成功）。
    pub status: &'a str,
}

/// 设置页：四个分类，模型与语言可保存，其余按当前实现如实标注。
pub fn settings_page(page: &SettingsPage<'_>) -> String {
    let nav = [
        ("model", "模型与搜索", "gear"),
        ("language", "翻译", "language"),
        ("keys", "快捷键与窗口", "keyboard"),
        ("sync", "WebDAV 同步", "sync"),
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

    let model_section = format!(
        r#"<section class="settings-section" id="panel-model"><h2>模型供应商</h2>
  <label class="field"><div>API 端点</div><div><input data-field="endpoint" type="url" value="{endpoint}" placeholder="https://api.example.com/v1"></div></label>
  <label class="field"><div>API Key</div><div class="field-control"><input data-field="api_key" type="password" value="{key}"><button class="btn line-btn" type="button" data-action="reveal">显示</button></div></label>
  <label class="field"><div>模型</div><div><input data-field="model" value="{model}" placeholder="deepseek-chat"></div></label>
  <label class="field"><div>额外请求参数<small>并进请求体的供应商扩展参数，JSON 对象；留空表示不加。</small></div><div><textarea data-field="provider_params" spellcheck="false" placeholder="{{&quot;reasoning_effort&quot;:&quot;off&quot;}}">{params}</textarea></div></label>
  <section class="settings-section"><h2>搜索工具</h2>
    <p class="notice">搜索工具还没有接入，这里先不提供可编辑字段。</p>
  </section>
</section>"#,
        endpoint = escape(page.endpoint),
        key = escape(page.api_key),
        model = escape(page.model),
        params = escape(page.provider_params),
    );

    let language_section = format!(
        r#"<section class="settings-section" id="panel-language" hidden><h2>默认翻译语言</h2>
  <label class="field"><div>源语言</div><div><select disabled><option>自动检测</option></select></div></label>
  <label class="field"><div>目标语言<small>翻译浮窗里改目标语言也会写到这里。</small></div><div>
    <select data-field="language">{options}</select></div></label>
</section>
<section class="settings-section" hidden><h2>输出</h2>
  <p class="notice">输出格式目前固定：保留段落，首次翻译关闭推理（reasoning 为 off）。</p>
</section>"#,
        options = ["简体中文", "English", "日本語"]
            .iter()
            .map(|language| format!(
                r#"<option{selected}>{language}</option>"#,
                selected = if *language == page.language { " selected" } else { "" }
            ))
            .collect::<String>(),
    );

    let keys_section = r#"<section class="settings-section" id="panel-keys" hidden><h2>全局快捷键</h2>
  <label class="field"><div>快捷聊天</div><div><input value="Ctrl+F1" readonly></div></label>
  <label class="field"><div>恢复最近会话<small>关闭小窗后计时；超时仍可从历史打开。</small></div><div><input value="3 分钟" readonly></div></label>
</section>
<section class="settings-section" hidden><h2>浮窗</h2>
  <p class="notice">浮窗行为目前固定：默认不置顶，未固定的窗口失焦即关闭，置顶后用标题条上的图钉取消。</p>
</section>"#;

    let sync_section = r#"<section class="settings-section" id="panel-sync" hidden><h2>服务器</h2>
  <p class="notice">WebDAV 同步尚未接入，下面的字段只作设计预览，暂不可编辑。</p>
  <label class="field"><div>WebDAV 地址</div><div><input type="url" value="https://dav.example.com/ai-tool/" disabled></div></label>
  <label class="field"><div>用户名</div><div><input value="desktop" disabled></div></label>
  <label class="field"><div>WebDAV 密码</div><div><input type="password" value="example-password" disabled></div></label>
  <label class="field"><div>自动同步</div><div><input type="checkbox" checked disabled></div></label>
</section>
<section class="settings-section" hidden><h2>快捷键冲突</h2>
  <p class="notice">同步后才会出现本机与远端的快捷键冲突；现在没有可合并的配置。</p>
</section>"#;

    let inner = format!(
        r#"<article class="settings-page">
  <div class="settings-grid">
    <nav class="settings-nav" aria-label="设置类别">
      <button class="side-row back" type="button" data-action="chat">{back}<span>返回会话</span></button>
      {nav}
    </nav>
    <section class="preferences">
      <h1 id="settings-title">模型与搜索</h1>
      <div class="settings-body">
        {model_section}
        {language_section}
        {keys_section}
        {sync_section}
      </div>
      <footer class="settings-footer">
        <span class="status" id="settings-status">{status}</span>
        <button class="btn line-btn" type="button" data-action="test">{sync}<span>测试端点</span></button>
        <button class="btn solid" type="button" data-action="save">保存设置</button>
      </footer>
    </section>
  </div>
</article>"#,
        back = icon("back"),
        nav = nav,
        model_section = model_section,
        language_section = language_section,
        keys_section = keys_section,
        sync_section = sync_section,
        status = escape(page.status),
        sync = icon("sync"),
    );
    shell(&inner, SETTINGS_SCRIPT)
}

const SETTINGS_SCRIPT: &str = r#"(function(){
  var titles={model:'模型与搜索',language:'翻译',keys:'快捷键与窗口',sync:'WebDAV 同步'};
  function post(value){ ipc.postMessage(JSON.stringify(value)); }
  function activate(key){
    var buttons=document.querySelectorAll('[data-setting]');
    for(var i=0;i<buttons.length;i++){
      var button=buttons[i];
      button.setAttribute('aria-current',button.getAttribute('data-setting')===key?'true':'false');
    }
    var sections=document.querySelectorAll('.settings-body .settings-section');
    var started=false;
    for(var j=0;j<sections.length;j++){
      var section=sections[j];
      var own=section.id==='panel-'+key;
      var child=section.closest('.settings-section')!==section;
      if(own){ started=true; section.hidden=false; continue; }
      if(child){ continue; }
      if(own===false && started){ section.hidden=true; }
    }
    document.getElementById('settings-title').textContent=titles[key]||'设置';
  }
  document.addEventListener('click',function(event){
    var nav=event.target.closest('[data-setting]');
    if(nav){ activate(nav.getAttribute('data-setting')); return; }
    var action=event.target.closest('[data-action]');
    if(!action){ return; }
    var name=action.getAttribute('data-action');
    if(name==='reveal'){
      var input=document.querySelector('[data-field=api_key]');
      var show=input.type==='password';
      input.type=show?'text':'password';
      action.textContent=show?'隐藏':'显示';
      return;
    }
    if(name==='save'){
      post({kind:'save',
        endpoint:value('endpoint'),api_key:value('api_key'),model:value('model'),
        provider_params:value('provider_params'),language:value('language')});
      return;
    }
    if(name==='test'){ post({kind:'test',endpoint:value('endpoint'),api_key:value('api_key'),model:value('model')}); return; }
    post({kind:name});
  });
  function value(field){
    var node=document.querySelector('[data-field='+field+']');
    return node?node.value.trim():'';
  }
  window.setStatus=function(tone,text){
    var node=document.getElementById('settings-status');
    node.textContent=text;
    node.className='status '+tone;
  };
})();"#;

/// 面板里的更早几轮：各折成一行，点开才看原文与译文。
///
/// 小窗是窄条，一个提问一个回答堆成气泡很快就挤满；折成一行之后，
/// 当前这轮才是主角，之前的翻译还是一条条能翻回去看。
pub fn panel_history(pairs: &[(String, String)]) -> String {
    if pairs.is_empty() {
        return String::new();
    }
    let rows = pairs
        .iter()
        .map(|(source, answer)| {
            format!(
                r#"<details class="earlier-turn"><summary><span class="earlier-peek">{peek}</span></summary><div class="earlier-body"><div class="earlier-src">{source}</div><div class="earlier-answer">{answer}</div></div></details>"#,
                peek = escape(&peek_line(source, 34)),
                source = escape(source),
                answer = crate::render::markdown(answer),
            )
        })
        .collect::<String>();
    format!(r#"<section class="earlier"><div class="earlier-title">更早的翻译</div>{rows}</section>"#)
}

/// 折行时显示的那半句：压掉换行与多余空白，超长就截断加省略号。
fn peek_line(text: &str, width: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > width {
        format!("{}…", flat.chars().take(width).collect::<String>())
    } else {
        flat
    }
}

/// 小窗里已经说过的轮次：用户原话与助手回答各画一段。
///
/// 重开小窗（三分钟内）时把它垫在当前回答上面，用户才看得出这是同一段对话；
/// 助手正文走 Markdown，用户原话按纯文本转义，避免把划进来的字符当成标记。
pub fn history_block(turns: &[(bool, String)]) -> String {
    let mut html = String::new();
    for (from_user, text) in turns {
        if *from_user {
            html.push_str(&format!(
                "<div class=\"user-bubble\">{}</div>",
                escape(text)
            ));
        } else {
            html.push_str(&format!(
                "<div class=\"assistant-row\"><div class=\"mark\">{}</div><div class=\"response\">{}</div></div>",
                mark(),
                crate::render::markdown(text)
            ));
        }
    }
    html
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_and_toolbar_close_on_escape() {
        let page = panel_page(&PanelPage {
            kind: PanelKind::Quick,
            source: "",
            target: "",
            pinned: false,
            answer: "",
        });
        assert!(page.contains("event.key!=='Escape'"), "小窗要接住 Esc：{page}");
        assert!(page.contains("post({kind:'close'})"));
        let bar = toolbar_page();
        assert!(bar.contains("event.key!=='Escape'"), "浮条也要接住 Esc：{bar}");
        assert!(bar.contains("action:'hide'"));
    }

    #[test]
    fn chat_page_has_every_hook_the_script_uses() {
        let page = chat_page(&ChatPage {
            model: "deepseek-chat",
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
        assert!(page.contains("data-action=\"settings\""));
        assert!(
            page.contains(r#"<textarea id="draft" aria-label="消息输入"></textarea>"#),
            "会话输入框不该带占位文案：{page}"
        );
    }

    #[test]
    fn chat_inputs_stay_blank_until_typed() {
        for kind in [
            PanelKind::Translate,
            PanelKind::Search,
            PanelKind::Explain,
            PanelKind::Quick,
        ] {
            let page = panel_page(&PanelPage {
                kind,
                source: "原文",
                target: "简体中文",
                pinned: false,
                answer: "",
            });
            assert!(
                !page.contains("placeholder="),
                "{kind:?} 小窗的输入框不该有占位文案"
            );
            assert!(page.contains(r#"<textarea id="draft" rows="2" aria-label="追问">"#));
        }
        let chat = chat_page(&ChatPage {
            model: "",
            history: "",
            title: "",
            conversation: "",
            hint: "",
        });
        assert!(!chat.contains("继续这个会话"), "会话输入框不该有占位文案");
    }

    #[test]
    fn chat_page_escapes_the_title_and_shows_the_hint() {
        let page = chat_page(&ChatPage {
            model: "<b>m</b>",
            history: "",
            title: "<script>x</script>",
            conversation: "",
            hint: "还没有配置密钥",
        });
        assert!(!page.contains("<script>x</script>"), "{page}");
        assert!(page.contains("&lt;script&gt;"), "{page}");
        assert!(page.contains("还没有配置密钥"));
        assert!(page.contains("&lt;b&gt;m&lt;/b&gt;"));
    }

    #[test]
    fn panel_page_puts_the_source_and_target_language_in() {
        let page = panel_page(&PanelPage {
            kind: PanelKind::Translate,
            source: "Restore the clipboard.",
            target: "English",
            pinned: false,
            answer: "<p>先恢复剪贴板。</p>",
        });
        assert!(page.contains("翻译"), "{page}");
        assert!(page.contains("Restore the clipboard."), "{page}");
        assert!(page.contains("<option selected>English</option>"), "{page}");
        assert!(page.contains("id=\"content\""), "{page}");
        assert!(page.contains("data-action=\"continue\""), "{page}");
        assert!(page.contains("Esc 关闭"));
    }

    #[test]
    fn quick_panel_shows_the_question_as_a_bubble_without_a_source_box() {
        let page = panel_page(&PanelPage {
            kind: PanelKind::Quick,
            source: "为什么本地划词也会慢？",
            target: "简体中文",
            pinned: true,
            answer: "<p>等系统返回选区。</p>",
        });
        assert!(page.contains("<div class=\"user-bubble\">"), "{page}");
        assert!(
            !page.contains("<details class=\"source-box\""),
            "快捷聊天不该有原文盒子：{page}"
        );
        assert!(page.contains("aria-pressed=\"true\""), "{page}");
        assert!(page.contains("已置顶 · Esc 关闭"), "{page}");
    }

    #[test]
    fn quick_panel_stays_clean_before_the_first_question() {
        let page = panel_page(&PanelPage {
            kind: PanelKind::Quick,
            source: "",
            target: "简体中文",
            pinned: false,
            answer: "<p>问点什么。</p>",
        });
        assert!(
            !page.contains("<div class=\"user-bubble\">"),
            "空问题不该画空气泡：{page}"
        );
    }

    #[test]
    fn settings_page_has_the_four_sections_and_a_save_button() {
        let page = settings_page(&SettingsPage {
            endpoint: "https://api.example.com/v1",
            api_key: "k",
            model: "deepseek-chat",
            provider_params: "{}",
            language: "简体中文",
            status: "",
        });
        for id in ["panel-model", "panel-language", "panel-keys", "panel-sync"] {
            assert!(page.contains(&format!("id=\"{id}\"")), "缺少 {id}");
        }
        assert!(page.contains("data-action=\"save\""));
        assert!(page.contains("data-field=\"endpoint\""));
        assert!(page.contains("尚未接入"), "未实现的同步与搜索要如实标注：{page}");
    }

    #[test]
    fn panel_page_lets_the_window_be_dragged_larger() {
        let page = panel_page(&PanelPage {
            kind: PanelKind::Translate,
            source: "As you know",
            target: "简体中文",
            pinned: false,
            answer: "",
        });
        // 无边框窗口没有系统边框，边缘拖拽要在页面里接住并回报尺寸。
        assert!(page.contains("pointerdown"), "{page}");
        assert!(page.contains("kind:'resize'"), "{page}");
        assert!(page.contains("left:!!edge.left"), "{page}");
        assert!(page.contains("nwse-resize"), "{page}");
    }

    #[test]
    fn panel_history_folds_earlier_turns_into_one_line_rows() {
        let pairs = vec![(
            "As you know, the New York Times".to_owned(),
            "**如你所知**，《纽约时报》".to_owned(),
        )];
        let html = panel_history(&pairs);
        assert!(html.contains("class=\"earlier\""), "{html}");
        assert!(html.contains("更早的翻译"), "{html}");
        assert!(html.contains("earlier-peek"), "{html}");
        assert!(html.contains("As you know"), "{html}");
        assert!(html.contains("<strong>如你所知</strong>"), "{html}");
        assert!(!html.contains("user-bubble"), "面板不再堆聊天气泡：{html}");
        assert!(panel_history(&[]).is_empty());
    }

    #[test]
    fn history_block_shows_both_sides_of_an_earlier_turn() {
        let turns = vec![
            (true, "Selection & capture".to_owned()),
            (false, "**捕获**选中文本".to_owned()),
        ];
        let html = history_block(&turns);
        assert!(html.contains("Selection &amp; capture"), "{html}");
        assert!(html.contains("<strong>捕获</strong>"), "{html}");
        assert!(html.contains("class=\"user-bubble\""), "{html}");
        assert!(html.contains("class=\"assistant-row\""), "{html}");
        assert!(history_block(&[]).is_empty());
    }

    fn toolbar_has_the_three_actions_and_a_close() {
        let page = toolbar_page();
        for action in ["translate", "search", "explain", "hide"] {
            assert!(
                page.contains(&format!("data-action=\"{action}\"")),
                "工具条缺少 {action}"
            );
        }
        for label in ["翻译", "搜索", "解释"] {
            assert!(page.contains(label), "工具条缺少文案 {label}");
        }
        assert!(page.contains("selection-bar"), "工具条要用原型里的类名");
        assert!(page.contains("kind:'bar'"), "工具条动作要带独立的消息类型");
        assert!(!page.contains("id=\"titlebar\""), "工具条没有标题条");
    }

    #[test]
    fn translate_button_is_plain_until_hovered() {
        let page = toolbar_page();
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
}
