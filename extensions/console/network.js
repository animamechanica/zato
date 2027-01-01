'use strict';

// Independent polling keeps sign-in progress current without replacing edits
// during the regular dashboard refresh.
function renderNetwork(){
  if($('tailnet'))return;
  $('view').innerHTML='<section id="tailnet" class="sheet"><h2>Tailscale</h2></section>';
  const sheet=$('tailnet'),endpoint=admin+'tailnet';
  const active=()=>sheet.isConnected&&page==='network'&&snapshot;
  let previous='',busy=false,timer;
  const labels={
    off:msg("Отключена"),connecting:msg("Подключение…"),ready:msg("Подключена"),
    login:msg("Требуется вход"),approval:msg("Ожидает одобрения"),certificate:msg("Выпуск сертификата"),
    no_certificate:msg("HTTPS недоступен"),certificate_failed:msg("Ошибка сертификата"),
    not_installed:msg("Не установлено"),unavailable:msg("Недоступно"),failed:msg("Ошибка подключения")
  };
  const hints={
    not_installed:msg("Установите zato-tailnet рядом с ZATO и перезапустите шлюз."),
    unavailable:msg("Проверьте, запущен ли процесс zato-tailnet."),
    approval:msg("Подтвердите устройство на сервере управления."),
    login:msg("Откройте ссылку для входа или проверьте ключ регистрации."),
    no_certificate:msg("Сервер не выдал домен для HTTPS. Проверьте MagicDNS и настройки сертификатов."),
    certificate_failed:msg("Проверьте DNS. Через пять минут ZATO повторит попытку."),
    failed:msg("Проверьте адрес сервера и ключ регистрации.")
  };
  function edit(data){
    const c=data.config;
    const toggle=(id,title,help,on)=>'<label class="switchRow"><input type="checkbox" role="switch" id="'+id+'"'+
      (on?' checked':'')+'><span>'+title+'<small>'+help+'</small></span></label>';
    return '<form id="netForm" autocomplete="off">'+
      '<label>'+msg("Имя устройства")+'<input id="netName" class="ui-control" required maxlength="63" autocapitalize="off" spellcheck="false" pattern="[a-z0-9]([a-z0-9\\-]{0,61}[a-z0-9])?" value="'+esc(c.hostname)+'"></label>'+
      '<label>'+msg("Сервер управления")+'<select class="ui-control" id="netProvider">'+
      options([['tailscale','Tailscale'],['custom',msg("Headscale или другой сервер")]],c.control_url?'custom':'tailscale')+'</select></label>'+
      '<label id="netServerRow">'+msg("Адрес сервера")+'<input type="url" class="ui-control" id="netServer" placeholder="https://headscale.example.com" value="'+esc(c.control_url)+'" maxlength="1024" spellcheck="false"></label>'+
      '<label>'+msg("Ключ регистрации")+'<input type="password" class="ui-control" autocomplete="new-password" id="netKey" maxlength="4096">'+
      '<small id="netAdvice"></small></label>'+
      '<div class="netAccess">'+
      toggle('netApi','API',msg("Для приложений. Нужен ключ ZATO."),c.api)+
      toggle('netConsole',msg("Консоль"),msg("Нужен ключ оператора."),c.console)+'</div>'+
      '<details'+(!c.https||c.tags?.length?' open':'')+'><summary>'+msg("Дополнительно")+'</summary>'+
      '<label>'+msg("Теги")+'<input id="netTags" class="ui-control" placeholder="tag:zato" spellcheck="false" value="'+esc((c.tags||[]).join(', '))+'"></label>'+
      toggle('netTls','HTTPS',msg("Автоматический сертификат. Без HTTPS доступен только API внутри сети по HTTP."),c.https)+
      '</details><div class="detailAction">'+
      (data.remembered?'<button type="button" class="ui-button ghost" id="netForget">'+msg("Забыть устройство")+'</button>':'')+
      '<button class="ui-button primary" id="netConnect">'+icon('networkIcon')+msg("Подключить")+'</button></div>'+
      '</form>';
  }
  function bindForm(data){
    const update=()=>{
      const custom=$('netProvider').value==='custom';
      $('netServerRow').hidden=!custom;
      $('netServer').disabled=!custom;
      $('netServer').required=custom;
      const remembered=data.remembered&&data.config.control_url===(custom?$('netServer').value.trim().replace(/\/+$/,''):'');
      $('netAdvice').textContent=remembered?msg("Повторный вход не нужен. Для смены учётной записи забудьте устройство."):
        msg("Оставьте пустым для входа в браузере. Ключ не сохраняется.");
      $('netKey').disabled=remembered;
      $('netTls').disabled=$('netConsole').checked;
      if($('netTls').disabled)$('netTls').checked=true;
      $('netConnect').disabled=!$('netConsole').checked&&!$('netApi').checked;
    };
    $('netProvider').onchange=()=>{$('netKey').value='';update()};
    $('netServer').oninput=()=>{$('netKey').value='';update()};
    $('netConsole').onchange=$('netApi').onchange=update;
    update();
    $('netForm').onsubmit=e=>{
      e.preventDefault();
      const config={hostname:$('netName').value,control_url:$('netServer').disabled?'':$('netServer').value.trim(),
        tags:$('netTags').value.split(/[,\s]+/).filter(Boolean),api:$('netApi').checked,
        console:$('netConsole').checked,https:$('netTls').checked};
      const auth_key=$('netKey').disabled?'':$('netKey').value.trim();
      $('netKey').value='';
      load({action:'connect',config,auth_key});
    };
    if($('netForget'))$('netForget').onclick=()=>{
      $('netForget').replaceWith(Object.assign(document.createElement('span'),{id:'netConfirm'}));
      $('netConfirm').innerHTML='<button type="button" class="danger">'+msg("Забыть вход на этом сервере?")+'</button> <button type="button" class="secondary">'+msg("Отмена")+'</button>';
      $('netConfirm').firstChild.onclick=()=>load({action:'logout'});
      $('netConfirm').lastChild.onclick=()=>{previous='';paint(data)};
    };
  }
  function paint(data){
    const key=JSON.stringify(data);
    if(key===previous)return;
    previous=key;
    const s=data.state,c=data.config;
    const tone=s==='ready'?'ok':['failed','certificate_failed','unavailable'].includes(s)?'bad':data.enabled?'warn':'';
    const line=(name,value)=>value?'<div class="detailAction"><span>'+name+'</span>'+code(value)+'</div>':'';
    let body='';
    if(s==='off')body=edit(data);
    else if(c){
      body='<div class="inset">'+line(msg("Имя устройства"),data.dns||c.hostname)+line('IP',data.ip)+
        line(msg("Сервер управления"),c.control_url||'Tailscale')+line(msg("Теги"),c.tags?.join(', '))+
        line('HTTPS',data.certificate==='ready'?msg("Готов"):null)+'</div>';
      if(data.login_url&&/^https:\/\//.test(data.login_url))body+='<a id="netLogin" class="ui-button primary" target="_blank" rel="noopener noreferrer" href="'+esc(data.login_url)+'">'+msg("Войти в браузере")+icon('next')+'</a>';
      if(data.api_url)body+='<div id="netAddress" class="detailAction">'+code(data.api_url)+'</div>';
      if(data.console_url)body+='<div class="detailAction">'+code(data.console_url)+'<a href="'+esc(data.console_url)+'" class="ui-button secondary" rel="noopener noreferrer" target="_blank">'+msg("Открыть консоль")+icon('next')+'</a></div>';
      body+='<div class="detailAction"><small class="help">'+msg("При отключении вход сохранится.")+'</small><button class="ui-button secondary" id="netOff">'+msg("Отключиться")+'</button></div>';
    }else{
      body='<button class="ui-button secondary" id="netRetry">'+icon('reload')+msg("Обновить")+'</button>';
    }
    sheet.innerHTML='<div class="detailAction"><h2>Tailscale</h2><span role="status">'+state(labels[s]||labels.failed,tone)+'</span></div>'+
        (hints[s]?'<p class="help">'+hints[s]+'</p>':'')+body+'<p class="feedback" id="netError" role="alert" hidden></p>';
    if($('netRetry'))$('netRetry').onclick=()=>load();
    if($('netOff'))$('netOff').onclick=()=>load({action:'disconnect'});
    if($('netAddress'))copyText(msg("Скопировать адрес API"),data.api_url,$('netAddress'));
    if(s==='off')bindForm(data);
  }
  async function load(body){
    if(!active()||busy)return;
    busy=true;
    clearTimeout(timer);
    sheet.setAttribute('aria-busy','true');
    if($('netError'))$('netError').hidden=true;
    try{
      const data=await api(endpoint,body);
      if(!active())return;
      paint(data);
      if(data.enabled||data.state==='unavailable')timer=setTimeout(()=>load(),data.state==='ready'?10000:1800);
    }catch(error){
      if(!active())return;
      if(!body)paint({state:'unavailable'});
      if($('netError')){
        $('netError').textContent=error.message==='400'?msg("Проверьте имя, адрес сервера и теги."):msg("Не удалось обновить настройки сети.");
        $('netError').hidden=false;
      }
      if(!body||error.message==='409')timer=setTimeout(()=>load(),4000);
    }finally{
      sheet.removeAttribute('aria-busy');
      busy=false;
    }
  }
  load();
}
