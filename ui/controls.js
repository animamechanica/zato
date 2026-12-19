'use strict';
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
