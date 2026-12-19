/* 本地富内容渲染。由 wry 的初始化脚本注入到 result / quick / full 三个视图。
 *
 * 模型只输出约定围栏块：chart 的正文是 ECharts option JSON，mermaid 的正文是
 * Mermaid 源码。这里的脚本只把页面里已有的 .rich-fallback 文本交给随应用打包的库，
 * 渲染出的内容写进 .rich-body；失败就留着原文。
 */
(function(){
  'use strict';
  var charts=[], seq=0, timer=0, queued=null, resizeTimer=0;

  function isDark(){
    var root=document.documentElement;
    return !!root&&root.getAttribute('data-theme')==='dark';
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

  function fail(block){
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
      if(option.backgroundColor===undefined){ option.backgroundColor='transparent'; }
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

  function renderMermaid(block,body,source){
    if(!body||!source.trim()){ fail(block); return; }
    var mermaid=ensureMermaid();
    if(!mermaid){ fail(block); return; }
    var id='rich-mermaid-'+(++seq);
    var stick=nearBottom(block);
    var pending;
    try{ pending=mermaid.render(id,source); }
    catch(e){ removeScratch(id); fail(block); return; }
    Promise.resolve(pending).then(function(result){
      if(!block.isConnected){ return; }
      var svg=result&&typeof result==='object'?result.svg:result;
      if(typeof svg!=='string'||svg.indexOf('<svg')<0){ throw new Error('empty diagram'); }
      body.innerHTML=svg;
      block.setAttribute('data-rich-state','ready');
      if(result&&typeof result.bindFunctions==='function'){
        try{ result.bindFunctions(body); }catch(e){}
      }
      if(stick){ pinBottom(block); }
    }).catch(function(){
      removeScratch(id);
      if(!block.isConnected){ return; }
      body.innerHTML='';
      fail(block);
    });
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

  function render(root){
    if(!root||!root.isConnected){ return; }
    forgetCharts();
    highlightCode(root);
    var stick=nearBottom(root);
    var blocks=root.querySelectorAll('figure.rich-block[data-rich-state="pending"]');
    for(var i=0;i<blocks.length;i++){
      var block=blocks[i];
      var kind=block.getAttribute('data-rich');
      var body=block.querySelector('.rich-body');
      var code=block.querySelector('.rich-fallback code');
      var source=code?code.textContent:'';
      if(kind==='chart'){ renderChart(block,body,source); }
      else if(kind==='mermaid'){ renderMermaid(block,body,source); }
      else{ fail(block); }
    }
    if(stick){ pinBottom(root); }
  }

  /* followUpdate 每 30ms 会把整段 innerHTML 换掉；流式期间不跟它抢，
   * 停下来 200ms 后才高亮和绘图。等待期间 .rich-fallback 一直显示原文。 */
  window.enhanceRich=function(root){
    if(!root){ return; }
    queued=root;
    if(timer){ clearTimeout(timer); }
    timer=setTimeout(function(){ timer=0; render(queued); },200);
  };

  window.addEventListener('resize',function(){
    if(resizeTimer){ clearTimeout(resizeTimer); }
    resizeTimer=setTimeout(function(){
      for(var i=0;i<charts.length;i++){
        try{ charts[i].resize(); }catch(e){}
      }
    },120);
  });
})();
