'use strict';
// Language names stay readable even if the current language is unfamiliar.
const languages={
  ru:['Русский','ru-RU'],
  en:['English','en-US','/ui/locales/en.json'],
  de:['Deutsch','de-DE','/ui/locales/de.json'],
  es:['Español','es-ES','/ui/locales/es.json'],
  fr:['Français','fr-FR','/ui/locales/fr.json'],
  pt:['Português (Brasil)','pt-BR','/ui/locales/pt.json'],
  ja:['日本語','ja-JP','/ui/locales/ja.json'],
  zh:['简体中文','zh-CN','/ui/locales/zh.json']
};
const languageKey='zato.language';
function languageCode(value){
  const code=value?.toLowerCase().split('-')[0];
  return Object.hasOwn(languages,code)?code:null;
}
function preferredLanguage(){
  const requested=languageCode(new URL(location.href).searchParams.get('lang'));
  if(requested)return requested;
  try{
    const saved=languageCode(localStorage.getItem(languageKey));
    if(saved)return saved;
  }catch{} // Browser preferences still work when storage is disabled.
  const preferences=navigator.languages?.length?navigator.languages:[navigator.language];
  for(const locale of preferences){
    const code=languageCode(locale);
    if(code)return code;
  }
  return 'en';
}
let language=preferredLanguage();
let uiLocale;
let messages={};

// Only translate interface copy. Never pass provider or operator data here.
function msg(source){
  return Object.hasOwn(messages,source)?messages[source]:source;
}
function translatePage(){
  const walker=document.createTreeWalker(document,NodeFilter.SHOW_TEXT);
  while(walker.nextNode()){
    const node=walker.currentNode;
    const key=node.data.trim();
    if(Object.hasOwn(messages,key))node.data=node.data.replace(key,()=>msg(key));
  }
  for(const attr of ['title','aria-label','placeholder','value']){
    for(const el of document.querySelectorAll('['+attr+']')){
      const value=el.getAttribute(attr);
      if(msg(value)!==value)el.setAttribute(attr,msg(value));
    }
  }
}
function languagePicker(){
  const picker=document.getElementById('language');
  for(const [code,[name,locale]] of Object.entries(languages)){
    const option=new Option(name,code,code===language,code===language);
    option.lang=locale;
    picker.add(option);
  }
  picker.previousElementSibling.textContent=language.toUpperCase();
  picker.title=msg('Язык')+' · '+languages[language][0];
  picker.onchange=()=>{
    const url=new URL(location.href);
    try{
      localStorage.setItem(languageKey,picker.value);
      url.searchParams.delete('lang');
    }catch{url.searchParams.set('lang',picker.value)}
    if(url.href===location.href)location.reload();
    else location.replace(url);
  };
}

async function startPage(){
  if(language!=='ru'){
    try{
      const response=await fetch(languages[language][2],{signal:AbortSignal.timeout(6000)});
      if(!response.ok)throw Error(response.status);
      const catalog=await response.json();
      if(!catalog?.['Язык'])throw Error('Missing language label');
      messages=catalog;
    }catch(error){
      console.warn('ZATO: language unavailable',language,error);
      language='ru';
    }
  }
  uiLocale=languages[language][1];
  document.documentElement.lang=language==='zh'||language==='pt'?uiLocale:language;
  if(language!=='ru')translatePage();
  languagePicker();
  // Fetch scripts in parallel with the dictionary, execute them in document
  // order only after all static text is localized.
  for(const link of document.querySelectorAll('link[rel=preload][as=script]')){
    const script=document.createElement('script');
    script.async=false;
    script.src=link.href;
    document.head.append(script);
  }
  document.body.hidden=false;
}
startPage();
