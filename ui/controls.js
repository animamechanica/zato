'use strict';
const esc = value => String(value ?? '—').replace(/[&<>"']/g, c =>
  ({'&':'&amp;', '<':'&lt;', '>':'&gt;', '"':'&quot;', "'":'&#39;'})[c]);
const code = v => '<code>'+esc(v)+'</code>';

// A target can be much wider than its alias. Keep both names selectable.
function aliasChanges(entries) {
  if(!entries.length)return '';
  const target=(title,name)=>'<div><dt>'+title+'</dt><dd>'+code(name)+'</dd></div>';
  return '<section class="inset ui-aliases"><h3>'+msg("Псевдонимы моделей")+' · '+entries.length+'</h3>'+
    entries.map(({alias,previous,model})=>{
      const label=!model?msg("Удалится"):previous?msg("Изменится"):msg("Добавится");
      const values=previous&&model
        ?target(msg("Было"),previous)+target(msg("Станет"),model)
        :target(msg("Модель"),model||previous);
      return '<div class="ui-alias"><div>'+code(alias)+'<span class="ui-badge badge-pill '+
        (previous?'badge-warning':'badge-success')+'">'+label+'</span></div><dl>'+values+'</dl></div>';
    }).join('')+'</section>';
}

// Keep the full list in the row's keyboard-accessible details.
function listPreview(items){
  if(!items.length)return '—';
  return '<span class="ui-list-preview" title="'+esc(items.join(', '))+'">'+code(items[0])+
    (items.length>1?'<span class="ui-badge badge-neutral badge-pill">+'+(items.length-1)+'</span>':'')+'</span>';
}

// Vetka RunFilter. The selected button stays in the DOM during data updates.
class VetkaSegments extends HTMLElement {
  connectedCallback(){
    this.classList.add('ui-segmented');
    this.setAttribute('role','group');
    const indicator=document.createElement('span');
    indicator.className='indicator';
    indicator.setAttribute('aria-hidden','true');
    this.prepend(indicator);
    const buttons=[...this.querySelectorAll('button')];
    const layout=()=>{
      const active=buttons.find(b=>b.getAttribute('aria-pressed')==='true');
      indicator.hidden=!active;
      if(!active)return;
      indicator.style.transform='translate('+active.offsetLeft+'px,'+active.offsetTop+'px)';
      indicator.style.width=active.offsetWidth+'px';
      indicator.style.height=active.offsetHeight+'px';
    };
    this.observer=new ResizeObserver(layout);
    this.observer.observe(this);
    for(const button of buttons)this.observer.observe(button);
    this.onclick=e=>{
      const target=e.target.closest('button');
      if(!target||target.disabled||target.getAttribute('aria-pressed')==='true')return;
      for(const b of buttons)b.setAttribute('aria-pressed',String(b===target));
      layout();
      this.dispatchEvent(new CustomEvent('select-option',{bubbles:true,detail:target.value}));
    };
    this.onkeydown=e=>{
      const enabled=buttons.filter(b=>!b.disabled);
      const i=enabled.indexOf(e.target);
      if(i<0)return;
      const n=enabled.length;
      const next={ArrowLeft:(i+n-1)%n,ArrowRight:(i+1)%n,Home:0,End:n-1}[e.key];
      if(next===undefined)return;
      e.preventDefault();
      enabled[next].focus({preventScroll:true});
      enabled[next].click();
    };
    layout();
  }
  disconnectedCallback(){
    this.observer.disconnect();
    this.querySelector('.indicator')?.remove();
  }
}
customElements.define('vetka-segments',VetkaSegments);

function weekDays(){
  return Array.from({length:7},(_,i)=>new Date(2024,0,i+1).toLocaleDateString(uiLocale,{weekday:'short'}));
}
function dayInputs(days=[0,1,2,3,4,5,6]){
  return weekDays().map((day,i)=>'<label><input type="checkbox" value="'+i+'"'+
    (days.includes(i)?' checked':'')+'>'+day+'</label>').join('');
}

// Scope selection to this fieldset. Notify the parent form once per batch.
function modelSelection(fieldset){
  const button=fieldset.querySelector('[data-select-models]');
  const fields=[...fieldset.querySelectorAll('input[type=checkbox]')];
  const count=fieldset.querySelector('output');
  function update(){
    const n=fields.filter(input=>input.checked).length;
    count.textContent=n+' / '+fields.length;
    button.textContent=n===fields.length&&n>0?msg('Снять выбор'):msg('Выбрать все модели');
    button.disabled=fields.length===0;
  }
  button.onclick=()=>{
    const checked=fields.some(input=>!input.checked);
    for(const input of fields)input.checked=checked;
    fields[0]?.dispatchEvent(new Event('change',{bubbles:true}));
  };
  fieldset.addEventListener('change',update);
  update();
  return update;
}

// A single, non-interactive readout for pointer, touch and keyboard use.
// Delegation keeps it attached when a chart is redrawn in the background.
function bindChartHints(root){
  const show=target=>{
    const point=target?.closest('.ui-chart [data-info]');
    const tip=point?.closest('.ui-chart').querySelector('.ui-chart-tip');
    for(const other of root.querySelectorAll('.ui-chart-tip:not(:empty)')){
      if(other!==tip)other.textContent='';
    }
    if(tip&&tip.textContent!==point.dataset.info)tip.textContent=point.dataset.info;
  };
  // Moving focus may scroll the page under a stationary mouse. Only an
  // actual pointer move over a bar should override keyboard selection.
  let hovered=null;
  root.addEventListener('pointermove',e=>{
    if(e.pointerType==='touch')return;
    const point=e.target.closest('.ui-chart [data-info]');
    if(point!==hovered){
      hovered=point;
      show(point);
    }
  });
  root.addEventListener('pointerout',e=>{
    if(hovered&&!root.contains(e.relatedTarget)){
      hovered=null;
      show(null);
    }
  });
  root.addEventListener('pointerdown',e=>show(e.target));
  root.addEventListener('focusin',e=>{hovered=null;show(e.target)});
  root.addEventListener('focusout',()=>show(null));
  root.addEventListener('keydown',e=>{
    if(e.key==='Escape')return show(null);
    const point=e.target.closest('g[data-info],.ui-hours button[data-info]');
    if(!point)return;
    const grid=point.closest('.ui-hours');
    const delta={ArrowLeft:-1,ArrowRight:1,ArrowUp:grid?-24:0,ArrowDown:grid?24:0}[e.key];
    if(!delta)return;
    e.preventDefault();
    const points=[...point.closest('.ui-chart').querySelectorAll('[data-info]')];
    const next=points[points.indexOf(point)+delta];
    if(next){
      point.tabIndex=-1;
      next.tabIndex=0;
      next.focus({preventScroll:true});
    }
  });
}

// Draw a separate path per run. A rate describes a whole interval (step
// area), while an observation sits at its midpoint (line and points).
function trendPath(ys,step,baseline=null){
  const area=baseline!==null;
  let html='',d='',start=0;
  ys.forEach((y,i)=>{
    if(!Number.isFinite(y))return;
    if(!d)start=i*step;
    if(area){
      d+=(d?'V':'M'+i*step+' ')+y+'H'+(i+1)*step;
    }else{
      d+=(d?'L':'M')+(i+.5)*step+' '+y;
    }
    if(Number.isFinite(ys[i+1]))return;
    if(area)html+='<path class="trendFill" d="'+d+'V'+baseline+'H'+start+'Z"/>';
    html+='<path class="trendLine" d="'+d+'"/>';
    d='';
  });
  return html;
}

// A round stroke stays round even in a stretched SVG view box.
function trendPoint(x,y,kind){
  return '<path class="trendPoint '+kind+'" d="M'+x+' '+y+'h0"/>';
}

// Points are [mean, maximum, sample count] or null for a gap.
function historyChart(points,label,format,date,ratio=false){
  const samples=points.filter(Boolean);
  if(!samples.length)return '<p>'+msg("Нет замеров за период")+'</p>';
  const n=samples.reduce((sum,p)=>sum+p[2],0);
  const mean=samples.reduce((sum,p)=>sum+p[0]*p[2],0)/n;
  const peak=Math.max(...samples.map(p=>p[1]));
  const low=Math.min(0,...samples.map(p=>p[0]));
  const high=Math.max(ratio?1:0,peak);
  const y=v=>86-82*(v-low)/(high-low||1);
  const w=600/points.length;
  const line=trendPath(points.map(p=>p?y(p[0]):null),w);
  const marks=points.map((p,i)=>{
    const text=date(i)+' – '+date(i+1)+' · '+(p?
      msg("Среднее")+' '+format(p[0])+' · '+msg("Пик")+' '+format(p[1])+' · '+msg("Замеры")+' '+p[2]:msg("Нет замеров"));
    const x=(i+.5)*w;
    return '<g tabindex="'+(i===points.length-1?0:-1)+'" data-info="'+esc(text)+'" aria-label="'+esc(text)+'">'+
      '<rect class="zone" x="'+i*w+'" width="'+w+'" height="90"/>'+
      (p?'<path class="range" d="M'+x+' '+y(p[0])+'V'+y(p[1])+'"/>'+
        '<path class="peak" d="M'+(x-w*.25)+' '+y(p[1])+'h'+w*.5+'"/>'+
        trendPoint(x,y(p[0]),'mean'):'')+'</g>';
  });
  return '<div class="ui-history ui-chart"><div class="ui-key"><span>'+msg("Среднее")+' <b>'+esc(format(mean))+
    '</b></span><span>'+msg("Пик")+' <b>'+esc(format(peak))+'</b></span><span>'+msg("Замеры")+' '+n+'</span></div>'+
    '<svg role="group" aria-label="'+esc(label)+'" viewBox="0 0 600 90" preserveAspectRatio="none">'+
    '<path class="guides" d="M0 4H600 M0 '+y(0)+'H600 M0 45H600 M0 86H600"/>'+line+marks.join('')+'</svg>'+
    '<div class="ui-chart-caption"><span>'+esc(date(0))+'</span><span>'+esc(date(points.length))+
    '</span><p class="ui-chart-tip" role="status"></p></div></div>';
}

// Monday first. Keep seven rows navigable with a single tab stop.
function hourGrid(counts){
  const max=Math.max(...counts);
  const first=counts.indexOf(max);
  const days=weekDays();
  const labels=Array.from({length:24},(_,i)=>'<span>'+(i%3===0?i:'')+'</span>').join('');
  const cells=counts.map((count,i)=>{
    const hour=String(i%24).padStart(2,'0')+':00';
    const day=days[Math.floor(i/24)];
    const text=day+' · '+hour+' · '+(count?msg("Запросы")+' '+count:msg("Нет записей"));
    const level=count?Math.ceil(5*Math.sqrt(count/max)):0;
    return (i%24===0?'<span>'+esc(day)+'</span>':'')+'<button type="button" class="level-'+level+
      '" tabindex="'+(i===first?0:-1)+'" data-info="'+esc(text)+'" aria-label="'+esc(text)+'"></button>';
  });
  return '<div class="ui-heat ui-chart"><div class="ui-hours" role="group" aria-label="'+msg("Запросы по часам")+
    '"><span></span>'+labels+cells.join('')+'</div><div class="ui-chart-caption"><span>'+msg('Нет записей')+
    '</span><i class="level-0"></i><i class="level-1"></i><i class="level-2"></i><i class="level-3"></i>'+
    '<i class="level-4"></i><i class="level-5"></i><span>'+max+'</span>'+
    '<p class="ui-chart-tip" role="status"></p></div></div>';
}

function metricBars(rows,format,max=Math.max(...rows.map(r=>r.value),0)||1){
  return '<div class="ui-ranking">'+rows.map(({title,value,note})=>
    '<div><span>'+esc(title)+'</span><b>'+esc(format(value))+'</b>'+
    '<progress class="ui-cache" aria-label="'+esc(title)+'" max="'+max+'" value="'+value+'"></progress>'+
    '<small>'+esc(note)+'</small></div>').join('')+'</div>';
}
