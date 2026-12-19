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
    button.textContent=msg(n===fields.length&&n>0?'Снять выбор':'Выбрать все модели');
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
  root.addEventListener('keydown',e=>{if(e.key==='Escape')show(null)});
}
