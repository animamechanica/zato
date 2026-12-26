'use strict';
const esc = value => String(value ?? '—').replace(/[&<>"']/g, c =>
  ({'&':'&amp;', '<':'&lt;', '>':'&gt;', '"':'&quot;', "'":'&#39;'})[c]);
const code = v => '<code>'+esc(v)+'</code>';

function metricLabel(label,percentile='',id=''){
  const suffix=percentile?' · '+esc(percentile):'';
  const full='<span class="metric-label">'+esc(label)+suffix+'</span>';
  const acronym={firstByte:'TTFB',gatewayFirst:'ZATO TTFT'}[id];
  const short=acronym||{hitRate:msg("Кеш"),gatewayTime:'ZATO',gatewayRate:'ZATO / 1k SSE'}[id];
  if(!short)return full;
  const tip='metric-tip-'+id;
  return '<div class="metric-heading">'+(acronym?'':full)+
    '<button type="button" class="metric-label" aria-describedby="'+tip+'">'+esc(short)+suffix+'</button>'+
    '<span role="tooltip" id="'+tip+'" hidden>'+esc(label)+'</span></div>';
}

// Keep the explanation out of the card layout, including on touch screens.
let metricTip;
function showMetricTip(button){
  if(metricTip&&metricTip===button?.nextElementSibling)return;
  if(metricTip)metricTip.hidden=true;
  metricTip=button?.nextElementSibling;
  if(!metricTip)return;
  metricTip.hidden=false;
  const top=innerWidth<1024?document.querySelector('.app-sidebar').getBoundingClientRect().bottom:0;
  metricTip.classList.toggle('below',button.getBoundingClientRect().top<top+metricTip.offsetHeight+8);
}
document.addEventListener('pointerover',e=>{
  if(e.pointerType!=='touch'&&e.target.matches('button.metric-label'))showMetricTip(e.target);
});
// Leaving an old card must not dismiss a different keyboard-focused tip.
function hideMetricTip(button){
  if(button.matches('button.metric-label')&&metricTip===button.nextElementSibling)showMetricTip();
}
document.addEventListener('pointerout',e=>{
  if(e.pointerType!=='touch'&&e.target!==document.activeElement)hideMetricTip(e.target);
});
document.addEventListener('click',e=>showMetricTip(e.target.closest('button.metric-label')));
document.addEventListener('focusin',e=>{
  // Browsers can leave a partly visible tab clipped in a scrollable sidebar.
  if(e.target.matches('.sidebar-groups :focus-visible'))
    e.target.scrollIntoView({block:'nearest',inline:'nearest'});
  if(e.target.matches('button.metric-label'))showMetricTip(e.target);
});
document.addEventListener('focusout',e=>hideMetricTip(e.target));
document.addEventListener('keydown',e=>{if(e.key==='Escape')showMetricTip()});

function filterChip(field,title,value){
  const label=esc(title+' · '+value);
  return '<button type="button" class="ui-filter-chip" data-remove-filter="'+esc(field)+'" aria-label="'+
    msg("Снять фильтр")+' · '+label+'"><span>'+label+'</span><svg aria-hidden="true"><use href="#close"/></svg></button>';
}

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

// Vetka SeriesChart geometry. Keep counts integral, ratios on a fixed scale
// and fractional timings readable. Node gauges may also be negative.
function chartScale(values,kind){
  const high=Math.max(0,...values),low=Math.min(0,...values);
  if(kind==='area'||(kind==='line'&&high===low))return [0,.25,.5,.75,1];
  if(kind==='bars'&&high<=4)return Array.from({length:Math.max(high,1)+1},(_,i)=>i);
  const raw=(high-low)/4;
  const power=10**Math.floor(Math.log10(raw));
  const size=[1,2,2.5,5,10].find(n=>n*power>=raw)*power;
  const step=kind==='bars'?Math.ceil(size):size;
  const first=Math.floor(low/step),last=Math.ceil(high/step);
  return Array.from({length:Math.max(1,last-first)+1},(_,i)=>(first+i)*step);
}

// Only adjacent samples share a solid line. A dashed guide across an
// internal gap has no fill, focus target or implied value of its own.
function trendPath(ys,step,baseline,kind,secondary=false){
  let html='',d='',start=0,last=-1,bridges='';
  ys.forEach((y,i)=>{
    if(y===null)return;
    const x=(i+.5)*step;
    if(last>=0&&last<i-1)bridges+='M'+(last+.5)*step+' '+ys[last]+'L'+x+' '+y;
    last=i;
    if(!d)start=kind==='area'?i*step:x;
    if(kind==='area'&&!secondary){
      d+=(d?'V':'M'+start+' ')+y+'H'+(i+1)*step;
    }else{
      d+=(d?'L':'M')+x+' '+y;
    }
    if(Number.isFinite(ys[i+1]))return;
    if(!secondary&&kind!=='sparse'){
      const end=kind==='area'?(i+1)*step:x;
      html+='<path class="trendFill" d="'+d+'L'+end+' '+baseline+'H'+start+'Z"/>';
    }
    html+='<path class="trendLine '+(secondary?'series-secondary':'series-primary')+'" d="'+d+'"/>';
    d='';
  });
  return (bridges?'<path class="trendGap '+(secondary?'series-secondary':'series-primary')+'" d="'+bridges+'"/>':'')+html;
}

// A round stroke stays round even in a stretched SVG view box.
function trendPoint(x,ys,i,kind,sparse=false){
  const isolated=ys[i-1]==null&&ys[i+1]==null;
  const edge=sparse&&(ys[i-1]==null||ys[i+1]==null);
  const dot='M'+x+' '+ys[i]+'h0';
  return '<path class="trendPoint '+kind+(isolated?' isolated':'')+(edge?' edge':'')+'" d="'+dot+'"/>'+
    (edge?'<path class="trendCenter" d="'+dot+'"/>':'');
}

// Round only the two top corners, like the compact .ui-bars example.
function chartBar(cx,y,w){
  if(y===100)return '<path class="zero" d="M'+(cx-w*.32)+' 100h'+w*.64+'"/>';
  const half=w*.39,r=Math.min(half,5,(100-y)/2);
  return '<path class="bar" d="M'+(cx-half)+' 100V'+(y+r)+'q0 -'+r+' '+r+' -'+r+
    'H'+(cx+half-r)+'q'+r+' 0 '+r+' '+r+'V100Z"/>';
}

// The SVG stretches only the data. HTML labels keep the kit typography at
// any width, including narrow cards and localized dates.
function seriesChart({label,kind,values,peaks,ratio=kind==='area',date,info,quality=[],markers=[]}){
  const samples=[...values,...(peaks||[])].filter(Number.isFinite);
  const ticks=chartScale(samples,ratio?'area':kind);
  const low=ticks[0],high=ticks.at(-1),w=300/values.length;
  const y=v=>Number.isFinite(v)?100*(high-v)/(high-low):null;
  const ys=values.map(y),tops=peaks?.map(y);
  const numeric=new Intl.NumberFormat(uiLocale,{notation:high-low>=10000?'compact':'standard',maximumSignificantDigits:4});
  const tick=v=>ratio?Math.round(v*100)+'%':numeric.format(v);
  const scale=samples.length?ticks.map(v=>'<span>'+esc(tick(v))+'</span>').join(''):'';
  const grid=samples.length?'<path class="guides" d="'+ticks.map(v=>'M0 '+y(v)+'H300').join('')+'"/>':'';
  const empty=samples.length?'':'<span class="chart-empty">'+msg('Нет замеров за период')+'</span>';
  // Avoid thin, disconnected wedges when only a few intervals have data.
  const firstSample=ys.findIndex(Number.isFinite),lastSample=ys.findLastIndex(Number.isFinite);
  const sparse=kind!=='bars'&&firstSample>=0&&
    (lastSample-firstSample<2||ys.slice(firstSample,lastSample).includes(null));
  const primary=kind==='bars'?'':trendPath(ys,w,y(0),sparse?'sparse':kind);
  const secondary=tops?trendPath(tops,w,y(0),'line',true):'';
  const marks=ys.map((height,i)=>{
    const text=esc(info(i)),cx=(i+.5)*w;
    let mark='';
    if(height!==null){
      mark=kind==='bars'?chartBar(cx,height,w):trendPoint(cx,ys,i,tops?'mean':'sample',sparse);
      if(tops)mark+=trendPoint(cx,tops,i,'series-secondary');
    }
    return '<g data-quality="'+esc(quality[i]||'')+'" tabindex="'+(i===ys.length-1?0:-1)+
      '" aria-label="'+text+'" data-info="'+text+'"><rect class="zone" x="'+i*w+
      '" width="'+w+'" height="100"/>'+mark+'</g>';
  }).join('');
  // Keep the full event descriptions on each interactive interval. Label
  // only separated flags so consecutive changes never overwrite each other.
  let last=-Infinity;
  const flags=markers.some(Boolean)?'<div class="chart-flags" aria-hidden="true">'+ys.map((_,i)=>{
    if(!markers[i])return '<span></span>';
    const show=i-last>=ys.length/4;
    if(show)last=i;
    const edge=i+.5<ys.length*.13?'start':i+.5>ys.length*.87?'end':'';
    return '<span class="chart-marker '+edge+'">'+(show?'<b>'+esc(markers[i])+'</b>':'')+'</span>';
  }).join('')+'</div>':'';
  const times=[0,.25,.5,.75,1].map(t=>'<span>'+esc(date(t*ys.length))+'</span>').join('');
  return '<div class="chart-frame'+(flags?' annotated':'')+'">'+
    '<div class="chart-scale" aria-hidden="true">'+scale+'</div><div class="chart-plot">'+
    '<svg role="group" data-chart="'+kind+'"'+(sparse?' class="sparse"':'')+' aria-label="'+esc(label)+'" viewBox="0 0 300 100" preserveAspectRatio="none">'+
    grid+primary+secondary+marks+'</svg>'+flags+empty+'</div>'+
    '<div class="chart-dates" aria-hidden="true">'+times+'</div></div>';
}

// Points are [mean, maximum, sample count] or null for a gap.
function historyChart(points,label,format,date,ratio=false){
  const samples=points.filter(Boolean);
  if(!samples.length)return '<p>'+msg("Нет замеров за период")+'</p>';
  const n=samples.reduce((sum,p)=>sum+p[2],0);
  const mean=samples.reduce((sum,p)=>sum+p[0]*p[2],0)/n;
  const peak=Math.max(...samples.map(p=>p[1]));
  const info=i=>{
    const p=points[i];
    return date(i)+' – '+date(i+1)+' · '+(p?
      msg("Среднее")+' '+format(p[0])+' · '+msg("Пик")+' '+format(p[1])+' · '+msg("Замеры")+' '+p[2]:msg("Нет замеров"));
  };
  const frame=seriesChart({label,kind:'line',ratio,values:points.map(p=>p?.[0]),peaks:points.map(p=>p?.[1]),date,info});
  return '<div class="ui-history ui-chart">'+frame+
    '<div class="ui-chart-caption chart-legend"><span class="series-primary">'+msg("Среднее")+' <b>'+esc(format(mean))+
    '</b></span><span class="series-secondary">'+msg("Пик")+' <b>'+esc(format(peak))+'</b></span><span>'+msg("Замеры")+' '+n+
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
