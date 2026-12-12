'use strict';
const $=id=>document.getElementById(id);
function active() {
  const section=location.hash||'#kit';
  document.querySelectorAll('nav a').forEach(a=>{
    a.classList.toggle('nav-active',a.hash===section);
    if(a.hash===section)a.setAttribute('aria-current','page');
    else a.removeAttribute('aria-current');
  });
}
window.addEventListener('hashchange',active);
active();
$('theme').onclick=()=>{
  const root=document.documentElement;
  if(root.dataset.tone)delete root.dataset.tone;
  else root.dataset.tone='ink';
  $('theme').querySelector('span').textContent=root.dataset.tone?'Светлая тема':'Тёмная тема';
  $('theme').querySelector('use').setAttribute('href',root.dataset.tone?'#sun':'#moon');
};
document.querySelectorAll('[data-step]').forEach(button=>{
  button.onclick=()=>$('count').stepUp(Number(button.dataset.step));
});
const hint=$('hint').textContent;
$('client').oninput=()=>{
  const valid=/^[a-zA-Z0-9._-]{0,128}$/.test($('client').value);
  $('client').setAttribute('aria-invalid',String(!valid));
  $('hint').classList.toggle('bad',!valid);
  $('hint').textContent=valid?hint:'Проверьте символы в названии клиента.';
};
const reason=document.querySelector('textarea');
reason.oninput=()=>{
  const valid=!!reason.value.trim();
  reason.setAttribute('aria-invalid',String(!valid));
  $('required').hidden=valid;
};
$('resetKit').onclick=()=>{
  document.querySelectorAll('input,textarea,select').forEach(field=>{
    if(field.type==='checkbox')field.checked=field.defaultChecked;
    else if(field.tagName==='SELECT')field.selectedIndex=0;
    else field.value=field.defaultValue;
  });
  reason.oninput();
  $('client').oninput();
};
function openDialog(danger){
  $('modalTitle').textContent=danger?'Вывести узел':'Проверка маршрута';
  $('accept').className='ui-button '+(danger?'danger':'primary');
  $('accept').textContent=danger?'Вывести':'Готово';
  $('modal').showModal();
}
$('preview').onclick=()=>openDialog(false);
$('confirm').onclick=()=>openDialog(true);
$('closeDialog').onclick=$('cancel').onclick=()=>$('modal').close();
let timer;
$('accept').onclick=()=>{
  $('modal').close();
  $('toast').hidden=false;
  $('toast').textContent='Пример выполнен. Данные не изменились.';
  clearTimeout(timer);
  timer=setTimeout(()=>{$('toast').hidden=true},2500);
};
