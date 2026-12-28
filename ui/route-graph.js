'use strict';

// Vetka GraphNodeCard and its ports, adapted for a fixed, layered layout.
// Keep complete paths: a shared middle card does not imply a cross product.
class RouteGraph extends HTMLElement {
  connectedCallback(){
    this.observer=new ResizeObserver(()=>this.draw());
    this.observer.observe(this);
    this.onclick=e=>{
      const card=e.target.closest('.graphCard');
      if(!card)return;
      if(e.target.closest('.graphHandle')){
        if(!e.detail||!this.suppressClick)this.onconnect?.(card.item);
      }else this.onpick?.(card.item);
    };
    this.onpointerover=e=>{if(e.pointerType!=='touch'&&!this.drag)this.highlight(e.target.closest('.graphCard')?.item)};
    this.onpointerleave=()=>{if(!this.drag)this.highlight(null)};
    this.onfocusin=e=>this.highlight(e.target.closest('.graphCard')?.item);
    this.onfocusout=()=>this.highlight(null);
    this.onpointerdown=e=>this.begin(e);
    this.onpointermove=e=>this.move(e);
    this.onpointerup=e=>this.end(e);
    this.onlostpointercapture=this.onpointercancel=e=>{if(e.pointerId===this.drag?.id)this.cancel()};
    this.stopDrag=e=>{
      if(this.drag&&(e.type==='blur'||e.key==='Escape')){
        e.preventDefault();
        this.cancel();
      }
    };
    window.addEventListener('keydown',this.stopDrag);
    window.addEventListener('blur',this.stopDrag);
  }
  disconnectedCallback(){
    this.cancel();
    this.observer.disconnect();
    window.removeEventListener('keydown',this.stopDrag);
    window.removeEventListener('blur',this.stopDrag);
  }
  update(columns,paths){
    this.cancel();
    this.observer.disconnect();
    this.paths=paths;
    this.current=null;
    this.cards=new Map();
    const destinations=new Map();
    for(const path of paths){
      for(let i=1;i<path.length;i++){
        const from=path[i-1],to=path[i];
        if(!from||!to)continue;
        if(!destinations.has(from))destinations.set(from,new Set());
        destinations.get(from).add(to.title);
      }
    }
    const previous=this.contains(document.activeElement)?document.activeElement:null;
    const pending=previous?.closest('.graphCard')?.item;
    const renderCard=item=>{
      const handle=item.connect?'<button type="button" class="graphHandle" aria-label="'+esc(item.connect)+'" title="'+esc(item.connect)+'"><svg aria-hidden="true"><use href="#plus"/></svg></button>':'';
      const downstream=destinations.get(item);
      return '<div class="graphCard">'+
        '<button type="button" class="graphPick" aria-pressed="'+!!item.selected+'" title="'+esc(item.tip||item.title)+'">'+
        '<strong>'+esc(item.title)+'</strong>'+(item.note?'<span>'+esc(item.note)+'</span>':'')+
        (item.compact?'<span class="graphShort">'+esc(item.compact)+'</span>':'')+
        (item.extra?'<small>'+esc(item.extra)+'</small>':'')+
        (downstream?'<small class="graphDest">→ '+esc([...downstream].join(', '))+'</small>':'')+
        '</button>'+handle+'</div>';
    };
    this.innerHTML='<svg class="graphLines" aria-hidden="true"></svg>'+columns.map(({title,items})=>
      '<section class="graphColumn"><h3>'+esc(title)+' <span>'+items.length+'</span></h3>'+
      '<div class="graphStack">'+items.map(renderCard).join('')+'</div></section>').join('');
    this.canvas=this.querySelector('.graphLines');
    this.observer.observe(this);
    let focus;
    const items=columns.flatMap(c=>c.items);
    this.querySelectorAll('.graphCard').forEach((el,i)=>{
      const item=items[i];
      el.item=item;
      el.dataset.kind=item.kind;
      if(item.status)el.dataset.status=item.status;
      if(item.action)el.classList.add('graphTarget');
      this.cards.set(item,el);
      this.observer.observe(el);
      if(pending&&pending.kind===item.kind&&pending.id===item.id)
        focus=el.querySelector(previous.matches('.graphHandle')?'.graphHandle':'.graphPick');
    });
    this.draw();
    focus?.focus({preventScroll:true});
  }
  draw(){
    if(!this.canvas)return;
    const bounds=this.canvas.getBoundingClientRect();
    if(!bounds.width)return;
    const boxes=new Map();
    for(const [item,el] of this.cards){
      const r=el.getBoundingClientRect();
      boxes.set(item,{x:r.left-bounds.left,right:r.right-bounds.left,y:r.top+r.height/2-bounds.top});
    }
    const seen=new Map();
    this.edges=[];
    for(const path of this.paths){
      for(let i=1;i<path.length;i++){
        const a=path[i-1],b=path[i];
        if(!a||!b)continue;
        if(!seen.has(a))seen.set(a,new Set());
        if(seen.get(a).has(b))continue;
        seen.get(a).add(b);
        const start=boxes.get(a),end=boxes.get(b);
        this.edges.push({a,b,d:this.curve(start.right,start.y,end.x-6,end.y)});
      }
    }
    this.canvas.innerHTML=this.edges.map(({d})=>'<path d="'+d+'"/>').join('')+
      '<path class="graphPreview"/>';
    this.edges.forEach((edge,i)=>edge.line=this.canvas.children[i]);
    if(this.current)this.highlight(this.current);
    if(this.drag)this.preview();
  }
  curve(x,y,toX,toY){
    const dx=Math.max(24,(toX-x)*.55);
    return 'M'+x+' '+y+' C'+(x+dx)+' '+y+' '+(toX-dx)+' '+toY+' '+toX+' '+toY;
  }
  highlight(item){
    this.current=item;
    if(!this.cards)return;
    const related=new Set([item]),next=new Map();
    if(item)for(const path of this.paths){
      if(!path.includes(item))continue;
      for(const member of path)related.add(member);
      for(let i=1;i<path.length;i++){
        if(!next.has(path[i-1]))next.set(path[i-1],new Set());
        next.get(path[i-1]).add(path[i]);
      }
    }
    for(const [entry,el] of this.cards)el.classList.toggle('related',!!item&&related.has(entry));
    for(const {a,b,line} of this.edges||[]){
      const active=!!next.get(a)?.has(b);
      line.classList.toggle('lit',active);
      line.classList.toggle('faint',!!item&&!active);
    }
  }
  begin(e){
    const handle=e.target.closest('.graphHandle');
    if(!handle||!e.isPrimary||e.button!==0)return;
    this.suppressClick=false;
    if(!this.canvas.clientWidth)return; // Stacked cards use tap-to-connect.
    handle.setPointerCapture(e.pointerId);
    this.drag={id:e.pointerId,handle,startX:e.clientX,startY:e.clientY,from:handle.closest('.graphCard').item};
  }
  move(e){
    const drag=this.drag;
    if(!drag||e.pointerId!==drag.id)return;
    if(!drag.moved&&Math.hypot(e.clientX-drag.startX,e.clientY-drag.startY)<5)return;
    drag.moved=this.suppressClick=true;
    drag.x=e.clientX;
    drag.y=e.clientY;
    this.preview();
    if(!this.frame){
      const scroll=()=>{
        this.frame=0;
        if(!this.drag)return;
        const dy=drag.y<50?-12:drag.y>innerHeight-50?12:0;
        if(!dy)return;
        const y=scrollY;
        window.scrollBy(0,dy);
        if(scrollY!==y){this.preview();this.frame=requestAnimationFrame(scroll)}
      };
      this.frame=requestAnimationFrame(scroll);
    }
  }
  preview(){
    const drag=this.drag;
    if(!drag?.moved)return;
    const r=drag.handle.getBoundingClientRect(),box=this.canvas.getBoundingClientRect();
    const target=document.elementFromPoint(drag.x,drag.y)?.closest('.graphCard[data-kind=models]');
    drag.target?.classList.remove('landing');
    drag.target=this.contains(target)?target:null;
    drag.target?.classList.add('landing');
    this.canvas.lastElementChild.setAttribute('d',this.curve(r.left+r.width/2-box.left,r.top+r.height/2-box.top,drag.x-box.left,drag.y-box.top));
  }
  cancel(){
    if(!this.drag)return;
    const {handle,id,target}=this.drag;
    this.drag=null;
    this.suppressClick=true;
    cancelAnimationFrame(this.frame);
    this.frame=0;
    target?.classList.remove('landing');
    this.canvas.lastElementChild.removeAttribute('d');
    if(handle.hasPointerCapture(id))handle.releasePointerCapture(id);
    this.highlight(null);
  }
  end(e){
    const drag=this.drag;
    if(!drag||drag.id!==e.pointerId)return;
    if(!drag.moved){this.drag=null;return}
    drag.x=e.clientX;drag.y=e.clientY;
    this.preview();
    this.cancel();
    if(drag.target)this.onconnect?.(drag.from,drag.target.item);
  }
}
customElements.define('route-graph',RouteGraph);
