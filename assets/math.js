/* 数学公式渲染与 LaTeX 复制。
 *
 * 服务端把公式换成 <span class="math math-inline|math-display" data-tex="…"> 原文 </span>；
 * 这里把 data-tex 交给随应用离线打包的 MathJax（tex-svg）画成 SVG，失败时保留原文。
 * 复制（工具栏按钮与手动选区）时把公式换回 $…$ / $$…$$ 文本。
 */
(function(){
  'use strict';
  var cache=Object.create(null), cacheOrder=[], inflight=Object.create(null);
  var rendering=false, tries=0;
  var CACHE_LIMIT=200;

  function cacheKey(display,tex){ return (display?'D':'I')+'\u0000'+tex; }

  function keyFor(node){
    return cacheKey(node.classList.contains('math-display'),node.getAttribute('data-tex')||'');
  }

  function mathNodes(){
    var list=[];
    var found=document.querySelectorAll('.math[data-math-state="pending"]');
    for(var i=0;i<found.length;i++){ list.push(found[i]); }
    return list;
  }

  function applyCached(){
    var nodes=mathNodes();
    for(var i=0;i<nodes.length;i++){
      var node=nodes[i], key=keyFor(node);
      if(Object.prototype.hasOwnProperty.call(cache,key)){
        node.innerHTML=cache[key];
        node.setAttribute('data-math-state','ready');
      }
    }
  }

  function markFailedKey(key){
    var nodes=mathNodes();
    for(var i=0;i<nodes.length;i++){
      if(keyFor(nodes[i])===key){ nodes[i].setAttribute('data-math-state','failed'); }
    }
  }

  function remember(key,html){
    if(!Object.prototype.hasOwnProperty.call(cache,key)){ cacheOrder.push(key); }
    cache[key]=html;
    while(cacheOrder.length>CACHE_LIMIT){
      var old=cacheOrder.shift();
      delete cache[old];
    }
  }

  function typesetInput(display,tex){
    if(display){ return /^\\begin\{/.test(tex.trim())?tex:'\\['+tex+'\\]'; }
    return '\\('+tex+'\\)';
  }

  function readyMathJax(){
    var mj=window.MathJax;
    return mj&&mj.startup&&typeof mj.typeset==='function'?mj:null;
  }

  function renderPending(){
    if(rendering){ return; }
    var pending=mathNodes();
    if(!pending.length){ return; }
    var mj=readyMathJax();
    if(!mj){
      /* bundle 还没执行完（初始化脚本可能等 DOMContentLoaded 才运行）。 */
      if(tries++>200){
        for(var f=0;f<pending.length;f++){ pending[f].setAttribute('data-math-state','failed'); }
        return;
      }
      setTimeout(renderPending,50);
      return;
    }
    var work=[];
    for(var i=0;i<pending.length;i++){
      var node=pending[i], key=keyFor(node);
      if(Object.prototype.hasOwnProperty.call(cache,key)){
        node.innerHTML=cache[key];
        node.setAttribute('data-math-state','ready');
        continue;
      }
      if(inflight[key]){ continue; }
      inflight[key]=true;
      work.push({key:key,tex:node.getAttribute('data-tex')||'',display:node.classList.contains('math-display')});
    }
    if(!work.length){ return; }
    rendering=true;
    var host=document.createElement('div');
    host.setAttribute('aria-hidden','true');
    host.style.cssText='position:fixed;left:-9999px;top:0;width:10px;height:10px;overflow:hidden;opacity:0;pointer-events:none;';
    var scratch=[];
    for(var w=0;w<work.length;w++){
      var item=document.createElement('div');
      item.textContent=typesetInput(work[w].display,work[w].tex);
      host.appendChild(item);
      scratch.push(item);
    }
    document.body.appendChild(host);
    /* 用同步 typeset 而不是 typesetPromise：后者在 WebView2/无头环境里等不到
       document.whenReady 的完成信号（实测 4.1.3 一直 pending），而 typeset 当场完成。 */
    var ok=false;
    try{
      mj.typeset(scratch);
      ok=true;
    }catch(e){ ok=false; }
    try{ host.remove(); }catch(e){}
    for(var w=0;w<work.length;w++){
      var key=work[w].key;
      delete inflight[key];
      var html=scratch[w].innerHTML;
      if(ok&&html&&html.indexOf('<mjx-container')>=0){ remember(key,html); }
      else{ markFailedKey(key); }
    }
    rendering=false;
    applyCached();
    if(mathNodes().length){ setTimeout(renderPending,0); }
  }

  /* followUpdate 每批增量都会调用；重复调用只处理仍是 pending 的节点。 */
  window.enhanceMath=function(root){
    if(root===undefined||root===null){ return; }
    renderPending();
  };

  /* 复制时把公式还原为 $…$ / $$…$$。 */
  function replaceMath(root){
    var nodes=root.querySelectorAll('.math');
    for(var i=0;i<nodes.length;i++){
      var el=nodes[i];
      var tex=el.getAttribute('data-tex')||'';
      var text=el.classList.contains('math-display')?'$$'+tex+'$$':'$'+tex+'$';
      if(el.parentNode){ el.parentNode.replaceChild(document.createTextNode(text),el); }
    }
  }

  function renderedText(node){
    var holder=document.createElement('div');
    holder.className='answer-text';
    holder.setAttribute('aria-hidden','true');
    holder.style.cssText='position:fixed;left:-9999px;top:0;width:600px;opacity:0;pointer-events:none;';
    holder.appendChild(node);
    document.body.appendChild(holder);
    var text=node.innerText;
    holder.remove();
    return text;
  }

  window.mathCopyText=function(root){
    if(!root){ return ''; }
    var clone=root.cloneNode(true);
    replaceMath(clone);
    return renderedText(clone);
  };

  function answerScope(range){
    var start=range.startContainer;
    var el=start.nodeType===1?start:start.parentElement;
    if(el&&el.closest){
      var scope=el.closest('.answer-text');
      if(scope){ return scope; }
    }
    var end=range.endContainer;
    el=end.nodeType===1?end:end.parentElement;
    return el&&el.closest?el.closest('.answer-text'):null;
  }

  function touchesMath(range,scope){
    var nodes=scope.querySelectorAll('.math');
    for(var i=0;i<nodes.length;i++){
      try{ if(range.intersectsNode(nodes[i])){ return true; } }catch(e){}
    }
    return false;
  }

  /* 选区边界落在公式内部时，把复制范围扩到整个公式，避免复制到 SVG 字形。 */
  function expandedRange(range){
    var copy=range.cloneRange();
    var startEl=copy.startContainer.nodeType===1?copy.startContainer:copy.startContainer.parentElement;
    var startMath=startEl&&startEl.closest?startEl.closest('.math'):null;
    if(startMath){ try{ copy.setStartBefore(startMath); }catch(e){} }
    var endEl=copy.endContainer.nodeType===1?copy.endContainer:copy.endContainer.parentElement;
    var endMath=endEl&&endEl.closest?endEl.closest('.math'):null;
    if(endMath){ try{ copy.setEndAfter(endMath); }catch(e){} }
    return copy;
  }

  document.addEventListener('copy',function(event){
    if(!event.clipboardData){ return; }
    var selection=window.getSelection?window.getSelection():null;
    if(!selection||selection.isCollapsed||!selection.rangeCount){ return; }
    var range=selection.getRangeAt(0);
    var scope=answerScope(range);
    if(!scope||!touchesMath(range,scope)){ return; }
    var box=document.createElement('div');
    box.appendChild(expandedRange(range).cloneContents());
    replaceMath(box);
    var text=renderedText(box);
    event.preventDefault();
    event.clipboardData.setData('text/plain',text);
  });
})();
