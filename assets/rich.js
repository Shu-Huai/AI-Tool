/* 本地富内容渲染。由 wry 的初始化脚本注入到 result / quick / full 三个视图。
 *
 * 模型只输出约定围栏块：chart 的正文是 ECharts option JSON，mermaid 的正文是
 * Mermaid 源码。这里的脚本只把页面里已有的 .rich-fallback 文本交给随应用打包的库，
 * 渲染出的内容写进 .rich-body；失败就留着原文。
 */
(function(){
  'use strict';
  var charts=[], seq=0, timer=0, queued=null, resizeTimer=0;
  var mermaidCache={}, mermaidRenders={};

  function isDark(){
    var root=document.documentElement;
    var theme=root?root.getAttribute('data-theme'):'';
    if(theme==='dark'){ return true; }
    if(theme==='system'){ return !!(window.matchMedia&&window.matchMedia('(prefers-color-scheme: dark)').matches); }
    return false;
  }

  function scrollerFor(node){
    if(!node||!node.closest){ return null; }
    return node.closest('#feed')||node.closest('#float-body');
  }

  function nearBottom(node){
    var scroller=scrollerFor(node);
    if(!scroller){ return false; }
    return scroller.scrollHeight-scroller.scrollTop-scroller.clientHeight<64;
  }

  function pinBottom(node){
    var scroller=scrollerFor(node);
    if(scroller){ scroller.scrollTop=scroller.scrollHeight; }
  }

  function fail(block, message){
    if(message){
      var status=block.querySelector('.rich-status');
      if(status){ status.textContent=message; }
    }
    block.setAttribute('data-rich-state','failed');
  }

  function forgetCharts(){
    var live=[];
    for(var i=0;i<charts.length;i++){
      var chart=charts[i];
      var dom=null;
      try{ dom=typeof chart.getDom==='function'?chart.getDom():null; }catch(e){}
      if(dom&&dom.isConnected){ live.push(chart); }
      else{ try{ chart.dispose(); }catch(e){} }
    }
    charts=live;
  }

  function cssColor(token){
    var probe=document.createElement('span');
    probe.style.cssText='position:absolute;visibility:hidden;pointer-events:none;color:var('+token+')';
    if(document.body){ document.body.appendChild(probe); }
    var value=probe?getComputedStyle(probe).color:'';
    if(probe&&probe.parentNode){ probe.parentNode.removeChild(probe); }
    return value||'';
  }

  /* 颜色令牌是 light-dark()，必须让浏览器解析成当前主题的具体色值再交给 canvas。 */
  var colors={};
  function tokenColor(token){
    if(!Object.prototype.hasOwnProperty.call(colors,token)){ colors[token]=cssColor(token); }
    return colors[token];
  }

  function isObject(value){
    return !!value&&typeof value==='object'&&!Array.isArray(value);
  }

  function node(tag,className){
    var element=document.createElement(tag);
    if(className){ element.className=className; }
    return element;
  }

  function addText(parent,tag,className,text){
    var element=node(tag,className);
    element.textContent=text;
    parent.appendChild(element);
    return element;
  }

  function emptyBody(body){
    while(body.firstChild){ body.removeChild(body.firstChild); }
  }

  function clipText(value,limit){
    /* 控制字符（C0/C1）按空白处理，与 Rust 字段的 split_whitespace 对齐。 */
    var cleaned=String(value).replace(/[\u0000-\u001F\u007F-\u009F]/g,' ').replace(/\s+/g,' ').trim();
    return Array.from(cleaned).slice(0,limit).join('');
  }

  function richSource(block){
    var code=block.querySelector('.rich-fallback code');
    return code?code.textContent:'';
  }

  function completeJson(source){
    try{ JSON.parse(source); return true; }catch(e){ return false; }
  }

  function hasFollowingContent(block){
    var current=block;
    while(current&&current.parentElement&&!current.parentElement.classList.contains('answer-text')){
      if(current.nextElementSibling){ return true; }
      current=current.parentElement;
    }
    return !!(current&&current.nextElementSibling);
  }

  /* 流式期间可安全渲染的条件：JSON 块必须已能完整解析（合法 JSON 的结尾就是它的
   * 结尾）；mermaid 没有可靠的结束标记，只在它后面已经出现内容时认为围栏闭合。
   * 未满足时保持 pending，继续显示原文，不标记失败。 */
  function blockIsComplete(block){
    var kind=block.getAttribute('data-rich');
    if(kind==='chart'||kind==='stats'||kind==='steps'||kind==='compare'){ return completeJson(richSource(block)); }
    if(kind==='mermaid'){ return hasFollowingContent(block); }
    return false;
  }

  function hasCompleteCandidate(root){
    var blocks=root.querySelectorAll('figure.rich-block[data-rich-state="pending"]');
    for(var i=0;i<blocks.length;i++){ if(blockIsComplete(blocks[i])){ return true; } }
    return false;
  }

  function mergeColors(target,defaults){
    for(var key in defaults){
      if(!Object.prototype.hasOwnProperty.call(defaults,key)){ continue; }
      if(isObject(defaults[key])){
        if(!isObject(target[key])){ target[key]={}; }
        mergeColors(target[key],defaults[key]);
      }
      else if((target[key]===undefined||target[key]===null)&&defaults[key]){
        target[key]=defaults[key];
      }
    }
  }

  function eachObject(section,apply){
    if(Array.isArray(section)){
      for(var i=0;i<section.length;i++){ if(isObject(section[i])){ apply(section[i]); } }
    }
    else if(isObject(section)){ apply(section); }
  }

  /* 只给模型已经写出的节补缺省色；不创建缺失的 tooltip/title/legend/坐标轴，
   * 否则会凭空多出提示框或坐标轴，改变图表的行为。 */
  function applyChartDefaults(option){
    if(!Array.isArray(option.color)||!option.color.length){
      var palette=['--brand','--data','--ok','--warn','--danger','--brand-2'].map(function(token){
        return tokenColor(token);
      }).filter(function(value){ return !!value; });
      if(palette.length){ option.color=palette; }
    }
    if(option.backgroundColor===undefined||option.backgroundColor===null){ option.backgroundColor='transparent'; }
    /* 同其它节：只在模型已经给出 textStyle 时补缺省色，不凭空创建该节。 */
    if(isObject(option.textStyle)){ mergeColors(option.textStyle,{color:tokenColor('--ink-muted')}); }
    eachObject(option.title,function(part){
      mergeColors(part,{
        textStyle:{color:tokenColor('--ink')},
        subtextStyle:{color:tokenColor('--ink-muted')}
      });
    });
    eachObject(option.tooltip,function(part){
      mergeColors(part,{
        backgroundColor:tokenColor('--surface-raised'),
        borderColor:tokenColor('--line'),
        textStyle:{color:tokenColor('--ink')}
      });
    });
    eachObject(option.legend,function(part){
      mergeColors(part,{textStyle:{color:tokenColor('--ink-muted')}});
    });
    var axis=function(part){
      mergeColors(part,{
        axisLabel:{color:tokenColor('--ink-muted')},
        axisLine:{lineStyle:{color:tokenColor('--line')}},
        splitLine:{lineStyle:{color:tokenColor('--line')}}
      });
    };
    eachObject(option.xAxis,axis);
    eachObject(option.yAxis,axis);
  }

  function ensureMermaid(){
    if(!window.mermaid||typeof window.mermaid.render!=='function'){ return null; }
    var dark=isDark();
    if(window.__richMermaidTheme!==dark){
      try{
        /* 用 Aurora Glass 的令牌给 Mermaid 的 base 主题配色；令牌是 light-dark()，
         * 必须借助探针元素让浏览器解析成当前主题的具体颜色。 */
        var brand=cssColor('--brand');
        var brandStrong=cssColor('--brand-strong');
        var brandSoft=cssColor('--brand-soft');
        var surface=cssColor('--surface');
        var raised=cssColor('--surface-raised');
        var ink=cssColor('--ink');
        var muted=cssColor('--ink-muted');
        var line=cssColor('--line');
        var lineStrong=cssColor('--line-strong');
        var data=cssColor('--data');
        var dataSoft=cssColor('--data-soft');
        window.mermaid.initialize({
          startOnLoad:false,
          securityLevel:'strict',
          theme:'base',
          htmlLabels:false,
          fontFamily:'"Segoe UI","Microsoft YaHei UI","Microsoft YaHei",sans-serif',
          flowchart:{htmlLabels:false,useMaxWidth:true,padding:14,nodeSpacing:44,rankSpacing:52},
          sequence:{useMaxWidth:true,actorMargin:36,messageMargin:32},
          themeVariables:{
            darkMode:dark,
            background:surface,
            fontFamily:'"Segoe UI","Microsoft YaHei UI","Microsoft YaHei",sans-serif',
            fontSize:'14px',
            primaryColor:brandSoft,
            primaryTextColor:ink,
            primaryBorderColor:brand,
            secondaryColor:raised,
            secondaryTextColor:ink,
            secondaryBorderColor:lineStrong,
            tertiaryColor:dataSoft,
            tertiaryTextColor:ink,
            tertiaryBorderColor:data,
            lineColor:lineStrong,
            textColor:ink,
            clusterBkg:raised,
            clusterBorder:line,
            edgeLabelBackground:surface,
            noteBkgColor:raised,
            noteTextColor:ink,
            noteBorderColor:lineStrong,
            actorBkg:brandSoft,
            actorBorder:brand,
            actorTextColor:ink,
            actorLineColor:lineStrong,
            signalColor:muted,
            signalTextColor:ink,
            labelBoxBkgColor:raised,
            labelBoxBorderColor:lineStrong,
            labelTextColor:ink,
            loopTextColor:ink,
            activationBkgColor:brandSoft,
            activationBorderColor:brand,
            sequenceNumberColor:ink,
            titleColor:brandStrong,
            mainBkg:brandSoft
          }
        });
        /* Mermaid 13 的 SVG 用 `--mermaid-*` 自定义属性控制着色（节点文字默认由
         * 背景色公式推导，深色模式下会变成深色字）。把我们的令牌直接写进这些
         * 属性，覆盖它按亮色背景推导出的文字和连线颜色。 */
        var overrides={
          fontFamily:'"Segoe UI","Microsoft YaHei UI","Microsoft YaHei",sans-serif',
          fontSize:'14px',
          mainBkg:brandSoft,
          nodeBorder:brand,
          nodeTextColor:ink,
          primaryBorderColor:brand,
          lineColor:lineStrong,
          arrowheadColor:lineStrong,
          edgeLabelBackground:surface,
          flowchartEdgeLabelBackground:surface,
          flowchartEdgeLabelColor:ink,
          strokeWidth:'1px'
        };
        var rootStyle=document.documentElement.style;
        for(var name in overrides){
          if(Object.prototype.hasOwnProperty.call(overrides,name)){
            rootStyle.setProperty('--mermaid-'+name,overrides[name]);
          }
        }
        window.__richMermaidTheme=dark;
      }catch(e){ return null; }
    }
    return window.mermaid;
  }

  function removeScratch(id){
    var node=document.getElementById('d'+id);
    if(node&&node.parentNode===document.body&&node.tagName!=='FIGURE'){ node.remove(); }
  }

  function renderChart(block,body,source){
    if(!body||!window.echarts||typeof window.echarts.init!=='function'){ fail(block); return; }
    var option;
    try{ option=JSON.parse(source); }catch(e){ fail(block); return; }
    if(!option||typeof option!=='object'||Array.isArray(option)){ fail(block); return; }
    /* 图表由 canvas 绘制；强制提示框也走 richText（canvas），不把模型给的
     * formatter 字符串插进页面 HTML。 */
    if(Array.isArray(option.tooltip)){
      for(var t=0;t<option.tooltip.length;t++){
        if(option.tooltip[t]&&typeof option.tooltip[t]==='object'){ option.tooltip[t].renderMode='richText'; }
      }
    }
    else if(option.tooltip&&typeof option.tooltip==='object'){
      option.tooltip.renderMode='richText';
    }
    var stick=nearBottom(block);
    try{
      applyChartDefaults(option);
      block.setAttribute('data-rich-state','ready');
      var chart=window.echarts.init(body,isDark()?'dark':null,{renderer:'canvas'});
      charts.push(chart);
      chart.setOption(option,true);
      if(stick){ pinBottom(block); }
    }catch(e){
      try{
        var old=window.echarts.getInstanceByDom(body);
        if(old){ old.dispose(); }
      }catch(ignored){}
      body.innerHTML='';
      fail(block);
    }
  }

  function showMermaid(block,svg,bind){
    var body=block.querySelector('.rich-body');
    if(!body){ return; }
    body.innerHTML=svg;
    block.setAttribute('data-rich-state','ready');
    if(typeof bind==='function'){ try{ bind(body); }catch(e){} }
  }

  function mermaidTargets(source){
    var list=[];
    var blocks=document.querySelectorAll('figure.rich-block[data-rich="mermaid"][data-rich-state="pending"]');
    for(var i=0;i<blocks.length;i++){ if(richSource(blocks[i])===source){ list.push(blocks[i]); } }
    return list;
  }

  /* Mermaid 渲染是异步的，而流式增量随时会把 DOM 换掉。用原文做缓存/在途标记：
   * 一次渲染完成后把结果填进当前所有同源 pending 块，避免每批增量都重画一张图。 */
  function renderMermaid(block,body,source){
    if(!body||!source.trim()){ fail(block); return; }
    if(Object.prototype.hasOwnProperty.call(mermaidCache,source)){
      body.innerHTML=mermaidCache[source];
      block.setAttribute('data-rich-state','ready');
      return;
    }
    if(mermaidRenders[source]){ return; }
    var mermaid=ensureMermaid();
    if(!mermaid){ fail(block); return; }
    mermaidRenders[source]=true;
    var id='rich-mermaid-'+(++seq);
    var stick=nearBottom(block);
    var pending;
    try{ pending=mermaid.render(id,source); }
    catch(e){ delete mermaidRenders[source]; removeScratch(id); fail(block); return; }
    Promise.resolve(pending).then(function(result){
      var svg=result&&typeof result==='object'?result.svg:result;
      if(typeof svg!=='string'||svg.indexOf('<svg')<0){ throw new Error('empty diagram'); }
      delete mermaidRenders[source];
      mermaidCache[source]=svg;
      var bind=result&&typeof result.bindFunctions==='function'?result.bindFunctions:null;
      var targets=mermaidTargets(source);
      if(block.isConnected&&targets.indexOf(block)<0){ targets.push(block); }
      for(var i=0;i<targets.length;i++){ showMermaid(targets[i],svg,bind); }
      if(block.isConnected&&stick){ pinBottom(block); }
    }).catch(function(){
      delete mermaidRenders[source];
      removeScratch(id);
      var targets=mermaidTargets(source);
      if(block.isConnected&&targets.indexOf(block)<0){ targets.push(block); }
      for(var i=0;i<targets.length;i++){ fail(targets[i]); }
    });
  }

  function renderStats(block,body,source){
    var failed='数据卡片解析失败，已显示原文。';
    if(!body){ fail(block,failed); return; }
    var data;
    try{ data=JSON.parse(source); }catch(e){ fail(block,failed); return; }
    if(!isObject(data)||!Array.isArray(data.items)){ fail(block,failed); return; }
    var cards=[];
    for(var i=0;i<data.items.length&&cards.length<6;i++){
      var item=data.items[i];
      if(!isObject(item)){ continue; }
      var label=typeof item.label==='string'?clipText(item.label,40):'';
      var value='';
      if(typeof item.value==='string'){ value=clipText(item.value,28); }
      else if(typeof item.value==='number'&&isFinite(item.value)){ value=clipText(String(item.value),28); }
      if(!label||!value){ continue; }
      var tone=['brand','positive','warning','negative'].indexOf(item.tone)>=0?item.tone:'brand';
      cards.push({
        label:label,
        value:value,
        note:typeof item.note==='string'?clipText(item.note,80):'',
        tone:tone
      });
    }
    if(!cards.length){ fail(block,failed); return; }
    var grid=node('div','stats-grid');
    for(var c=0;c<cards.length;c++){
      var card=node('div','stat-card');
      card.setAttribute('data-tone',cards[c].tone);
      addText(card,'div','stat-label',cards[c].label);
      addText(card,'div','stat-value',cards[c].value);
      if(cards[c].note){ addText(card,'div','stat-note',cards[c].note); }
      grid.appendChild(card);
    }
    emptyBody(body);
    body.appendChild(grid);
    block.setAttribute('data-rich-state','ready');
  }

  function renderSteps(block,body,source){
    var failed='步骤解析失败，已显示原文。';
    if(!body){ fail(block,failed); return; }
    var data;
    try{ data=JSON.parse(source); }catch(e){ fail(block,failed); return; }
    if(!isObject(data)||!Array.isArray(data.steps)){ fail(block,failed); return; }
    var steps=[];
    for(var i=0;i<data.steps.length&&steps.length<8;i++){
      var item=data.steps[i];
      if(!isObject(item)||typeof item.title!=='string'){ continue; }
      var title=clipText(item.title,80);
      if(!title){ continue; }
      var bodyText=typeof item.body==='string'?clipText(item.body,300):'';
      var state=['done','current','todo'].indexOf(item.state)>=0?item.state:'todo';
      steps.push({title:title,body:bodyText,state:state});
    }
    if(!steps.length){ fail(block,failed); return; }
    var list=node('ol','steps-list');
    for(var s=0;s<steps.length;s++){
      var step=node('li','step-item');
      step.setAttribute('data-state',steps[s].state);
      addText(step,'span','step-badge',String(s+1));
      var content=node('div','step-content');
      addText(content,'div','step-title',steps[s].title);
      if(steps[s].body){ addText(content,'div','step-body',steps[s].body); }
      step.appendChild(content);
      list.appendChild(step);
    }
    emptyBody(body);
    body.appendChild(list);
    block.setAttribute('data-rich-state','ready');
  }

  function compareSide(side){
    if(!isObject(side)||typeof side.title!=='string'||!Array.isArray(side.points)){ return null; }
    var title=clipText(side.title,40);
    if(!title){ return null; }
    var points=[];
    for(var i=0;i<side.points.length&&points.length<6;i++){
      var point=side.points[i];
      if(typeof point!=='string'){ continue; }
      var text=clipText(point,120);
      if(text){ points.push(text); }
    }
    if(!points.length){ return null; }
    return {title:title,points:points};
  }

  function renderCompare(block,body,source){
    var failed='对比卡片解析失败，已显示原文。';
    if(!body){ fail(block,failed); return; }
    var data;
    try{ data=JSON.parse(source); }catch(e){ fail(block,failed); return; }
    if(!isObject(data)){ fail(block,failed); return; }
    var left=compareSide(data.left), right=compareSide(data.right);
    if(!left||!right){ fail(block,failed); return; }
    var verdict=typeof data.verdict==='string'?clipText(data.verdict,200):'';
    var grid=node('div','compare-grid');
    var sides=[[left,'left'],[right,'right']];
    for(var i=0;i<sides.length;i++){
      var side=sides[i][0];
      var card=node('div','compare-side');
      card.setAttribute('data-side',sides[i][1]);
      addText(card,'div','compare-title',side.title);
      var list=node('ul','compare-points');
      for(var p=0;p<side.points.length;p++){ addText(list,'li','',side.points[p]); }
      card.appendChild(list);
      grid.appendChild(card);
    }
    emptyBody(body);
    body.appendChild(grid);
    if(verdict){ addText(body,'div','compare-verdict',verdict); }
    block.setAttribute('data-rich-state','ready');
  }

  function highlightCode(root){
    if(!window.hljs||typeof window.hljs.highlightElement!=='function'){ return; }
    var codes=root.querySelectorAll('pre > code');
    for(var i=0;i<codes.length;i++){
      var code=codes[i];
      if(code.closest('.rich-fallback')){ continue; }
      if(code.getAttribute('data-highlighted')==='yes'){ continue; }
      var match=/(?:^|\s)language-([A-Za-z0-9_-]+)/.exec(code.className||'');
      try{
        if(match&&typeof window.hljs.getLanguage==='function'&&!window.hljs.getLanguage(match[1])){ continue; }
        window.hljs.highlightElement(code);
      }catch(e){}
    }
  }

  function render(root, immediate){
    if(!root||!root.isConnected){ return; }
    forgetCharts();
    highlightCode(root);
    var stick=nearBottom(root);
    var blocks=root.querySelectorAll('figure.rich-block[data-rich-state="pending"]');
    for(var i=0;i<blocks.length;i++){
      var block=blocks[i];
      if(immediate&&!blockIsComplete(block)){ continue; }
      var kind=block.getAttribute('data-rich');
      var body=block.querySelector('.rich-body');
      var code=block.querySelector('.rich-fallback code');
      var source=code?code.textContent:'';
      var failure={
        stats:'数据卡片解析失败，已显示原文。',
        steps:'步骤解析失败，已显示原文。',
        compare:'对比卡片解析失败，已显示原文。'
      }[kind];
      /* 解析之后的 DOM 构建若抛异常也必须落到 failed，不能停在 pending。 */
      try{
        if(kind==='chart'){ renderChart(block,body,source); }
        else if(kind==='mermaid'){ renderMermaid(block,body,source); }
        else if(kind==='stats'){ renderStats(block,body,source); }
        else if(kind==='steps'){ renderSteps(block,body,source); }
        else if(kind==='compare'){ renderCompare(block,body,source); }
        else{ fail(block); }
      }catch(e){ fail(block,failure); }
    }
    if(stick){ pinBottom(root); }
  }

  /* followUpdate 会把已经完成的富内容节点搬回来复用；这里只要发现有块已经完整
   * （JSON 能解析 / mermaid 后面已有正文）就立刻画，不必等整轮结束。其余 pending
   * 块维持原文；停下来 200ms 后再做一次严格渲染，真正的坏块才标失败。 */
  window.enhanceRich=function(root){
    if(!root){ return; }
    queued=root;
    if(hasCompleteCandidate(root)){
      if(timer){ clearTimeout(timer); timer=0; }
      render(root,true);
      return;
    }
    if(timer){ clearTimeout(timer); }
    timer=setTimeout(function(){ timer=0; render(queued,false); },200);
  };

  window.addEventListener('resize',function(){
    if(resizeTimer){ clearTimeout(resizeTimer); }
    resizeTimer=setTimeout(function(){
      for(var i=0;i<charts.length;i++){
        try{ charts[i].resize(); }catch(e){}
      }
    },120);
  });

  /* 换主题（或跟随系统时系统换了配色）后，已经画好的图表和 Mermaid 不会自己变色：
   * 它们在渲染时就把当时的令牌写进了 canvas/SVG。这里把完成的富块退回 pending，
   * 再按原文重画；纯 DOM 卡片走 CSS 变量，本来就会自己变。 */
  function rethemeRich(){
    for(var i=0;i<charts.length;i++){
      try{ charts[i].dispose(); }catch(e){}
    }
    charts=[];
    mermaidCache={};
    window.__richMermaidTheme=null;
    var blocks=document.querySelectorAll('figure.rich-block');
    for(var j=0;j<blocks.length;j++){
      var block=blocks[j];
      if(block.getAttribute('data-rich-state')!=='ready'){ continue; }
      var body=block.querySelector('.rich-body');
      if(body){ body.innerHTML=''; }
      block.setAttribute('data-rich-state','pending');
    }
    render(document,true);
  }
  window.rethemeRich=rethemeRich;

  if(window.matchMedia){
    var scheme=window.matchMedia('(prefers-color-scheme: dark)');
    var follow=function(){
      var root=document.documentElement;
      if(root&&root.getAttribute('data-theme')==='system'){ rethemeRich(); }
    };
    if(scheme.addEventListener){ scheme.addEventListener('change',follow); }
    else if(scheme.addListener){ scheme.addListener(follow); }
  }
})();
