'use strict';

let mapFocus=null;
let mapMode='access';

function mapShortcut(kind,item){
  const button=document.createElement('button');
  button.className='ui-button secondary';
  button.innerHTML=icon('route')+msg("На карте");
  button.onclick=()=>{
    mapMode='access';
    mapFocus={kind,id:item.id};
    location.hash='map';
  };
  $('detail').append(button);
}

const mapOperation=o=>textOperations[o.operation]?.[0]||o.operation;
const mapPrivate=o=>!o.external&&o.processing_chain_private;
const mapAvailable=o=>!o.requires_private||mapPrivate(o);
const mapGranted=(policy,model)=>model.offers.some(o=>allowedBy(policy,model,o));
const mapSummary=values=>[...new Set(values)].join(' · ');

// Structural access follows /v1/models. Health is a separate, live node property.
function mapNodes(source){
  return source.nodes.map(n=>({kind:'nodes',id:n.id,title:nodeLabel(n.id),
    note:[mapMode==='access'&&n.provider!==n.id&&n.provider,n.external&&msg("Внешний")].filter(Boolean).join(' · '),
    extra:(states[n.state]||msg("Неизвестно"))+' · '+n.inflight+' / '+n.max_inflight,
    status:n.state,compact:n.external?msg("Внешний"):'',
    tip:[nodeLabel(n.id),n.provider,msg("Пул"),n.capacity_group,states[n.state],n.external?msg("Внешний"):''].filter(Boolean).join(' · '),
    terms:mapMode==='access'?[n.capacity_group,n.provider]:[]}));
}

function mapModel(model,offers){
  const ops=mapSummary(offers.map(mapOperation));
  return {kind:'models',id:model.id,title:model.aliases[0]||model.id,
    note:model.aliases.length?model.id:ops,extra:model.aliases.length?ops:'',
    tip:[...model.aliases,model.id,ops].filter(Boolean).join(' · '),terms:model.aliases};
}

// Two independent inputs to a node. Never infer provider → pool membership.
function infrastructureData(source){
  const nodes=mapNodes(source),paths=[];
  const providers=new Map(source.providers.map(p=>{
    const owner=p.owner&&p.owner!==p.id?p.owner:'';
    return [p.id,{kind:'providers',id:p.id,title:p.id,
      note:p.external?msg("Внешний"):msg("Частный"),extra:owner,
      tip:msg("Провайдер")+' · '+p.id,terms:[owner]}];
  }));
  const groups=new Map(source.groups.map(g=>[g.id,{kind:'groups',id:g.id,title:g.id,
    tip:msg("Пул ресурсов")+' · '+g.id,note:msg("Общий лимит")+' · '+g.limit,
    compact:String(g.limit),extra:g.reserve_for?msg("Резерв")+' · '+g.reserve_for:''}]));
  const targets=new Map(nodes.map(n=>[n.id,[]]));
  const models=source.models.map(model=>{
    const card=mapModel(model,model.offers);
    for(const id of new Set(model.offers.map(o=>o.node)))targets.get(id)?.push(card);
    return card;
  });
  source.nodes.forEach((n,i)=>{
    const downstream=targets.get(n.id);
    for(const input of [providers.get(n.provider),groups.get(n.capacity_group)]){
      if(!input)continue;
      if(!downstream.length)paths.push([input,nodes[i],null]);
      for(const model of downstream)paths.push([input,nodes[i],model]);
    }
  });
  return {providers:[...providers.values()],groups:[...groups.values()],nodes,models,paths};
}

function routeMapData(source){
  const nodes=mapNodes(source);
  const keys=source.keys.map(k=>({kind:'keys',id:k.id,title:source.stand?keyName(k):k.tenant,
    note:short(k.id)+(k.policy.gateway?' · ZATO':''),tip:keyName(k),
    compact:'…'+k.id.slice(-5),connect:source.stand?'':msg("Изменить доступ")+' · '+keyName(k)}));
  const byNode=new Map(nodes.map((n,i)=>[n.id,{card:n,index:i}]));
  const models=[],paths=[],chats=new Map();
  const selectedKey=mapFocus?.kind==='keys'?source.keys.find(k=>k.id===mapFocus.id):null;
  const selectedNode=mapFocus?.kind==='nodes'?mapFocus.id:null;
  const positions=new Map(keys.map(k=>[k,[]]));
  for(const model of source.models){
    const offers=model.offers.filter(o=>byNode.has(o.node)&&mapAvailable(o));
    const visible=offers.filter(o=>(!selectedNode||selectedNode===o.node)&&
      (!selectedKey||allowedBy(selectedKey.policy,model,o)));
    const card={...mapModel(model,visible.length?visible:offers),
      granted:selectedKey&&mapGranted(selectedKey.policy,model),
      order:Math.min(...offers.map(o=>byNode.get(o.node).index))};
    models.push(card);
    const used=new Set();
    source.keys.forEach(({policy},i)=>{
      const granted=offers.filter(o=>allowedBy(policy,model,o));
      if(!granted.length)return;
      positions.get(keys[i]).push(card);
      for(const id of new Set(granted.map(o=>o.node))){
        used.add(id);
        const path=[keys[i],card,byNode.get(id).card];
        paths.push(path);
        if(!policy.gateway&&granted.some(o=>isChat(o)&&o.node===id))chats.set(path,{key:keys[i].id,model:model.id});
      }
    });
    // Preserve published routes that no active key can currently use.
    for(const id of new Set(offers.map(o=>o.node))){
      if(!used.has(id))paths.push([null,card,byNode.get(id).card]);
    }
  }
  models.sort((a,b)=>a.order-b.order);
  models.forEach((card,i)=>card.order=i);
  for(const [key,allowed] of positions){
    key.order=allowed.length?allowed.reduce((n,m)=>n+m.order,0)/allowed.length:Infinity;
    if(!allowed.length)key.extra=msg("Нет доступных моделей");
  }
  keys.sort((a,b)=>a.order-b.order);
  return {keys,models,nodes,paths,chats};
}

function renderMap(){
  let root=$('routeMap');
  if(!root){
    $('view').innerHTML='<section id="routeMap" class="sheet">'+
      '<div class="mapBar"><vetka-segments id="mapMode" aria-label="'+msg("Карта маршрутов")+'">'+
      '<button type="button" value="access" aria-pressed="'+(mapMode==='access')+'">'+msg("Доступ")+'</button>'+
      '<button type="button" value="infrastructure" aria-pressed="'+(mapMode==='infrastructure')+'">'+msg("Инфраструктура")+'</button>'+
      '</vetka-segments><label>'+icon('find')+'<input id="mapSearch" class="ui-control" type="search" aria-label="'+
      msg("Поиск по карте")+'" placeholder="'+msg("Поиск по карте")+'"></label>'+
      '<button class="ui-button secondary" id="mapCompact" aria-pressed="false">'+icon('list')+msg("Компактно")+'</button>'+
      '<button class="ui-button secondary" id="mapDetails">'+icon('list')+msg("Подробнее")+'</button>'+
      '<button class="ui-button secondary" id="mapReset">'+icon('close')+msg("Сбросить")+'</button></div>'+
      '<p id="mapHelp" role="status"></p><route-graph id="routes"></route-graph><p id="mapLimit"></p></section>';
    root=$('routeMap');
    $('mapMode').addEventListener('select-option',e=>{
      mapMode=e.detail;
      mapFocus=null;
      $('mapSearch').value='';
      paintMap();
    });
    $('mapSearch').oninput=()=>{if(!mapFocus?.link)mapFocus=null;paintMap()};
    $('mapReset').onclick=()=>focusMap(null);
    $('mapDetails').onclick=()=>{
      const record=snapshot[mapFocus.kind].find(r=>r.id===mapFocus.id);
      if(mapFocus.kind==='providers'){
        const members=snapshot.nodes.filter(n=>n.provider===mapFocus.id);
        return details(record.id,[[msg("Владелец"),record.owner||record.id],
          [msg("Обработка"),record.external?msg("Внешняя"):msg("Частная")],
          [msg("Узлы"),members.map(n=>nodeLabel(n.id))]]);
      }
      if(record)inspect(mapFocus.kind,record);
    };
    root.onkeydown=e=>{
      if(e.key==='Escape'&&(mapFocus||$('mapSearch').value)){
        e.preventDefault();
        focusMap(null);
      }
    };
    const graph=$('routes');
    root.compact={access:Math.max(snapshot.models.length,snapshot.keys.length,snapshot.nodes.length)>10,
      infrastructure:Math.max(snapshot.models.length,snapshot.groups.length+snapshot.providers.length)>10};
    $('mapCompact').onclick=()=>{
      root.compact[mapMode]=!root.compact[mapMode];
      paintMap();
    };
    graph.onpick=card=>{
      if(mapFocus?.link&&card.kind==='models')return reviewLink(mapFocus.id,card.id);
      focusMap(card.selected?null:card);
    };
    graph.onconnect=(key,model)=>{
      if(model)return reviewLink(key.id,model.id);
      focusMap(key,true);
    };
  }
  // Request logs and changing probe ages must not interrupt a drag or typing.
  const permissions=JSON.stringify([snapshot.config.revision,snapshot.keys,snapshot.more_keys]);
  const signature=JSON.stringify([snapshot.providers,snapshot.groups,snapshot.nodes.map(n=>[n.id,n.name,n.provider,n.capacity_group,n.state,n.inflight,n.max_inflight])]);
  if(permissions===root.permissions&&(signature===root.signature||$('routes').drag))return;
  root.permissions=permissions;
  root.signature=signature;
  if(mapFocus&&!snapshot[mapFocus.kind].some(r=>r.id===mapFocus.id))mapFocus=null;
  paintMap();
}

function focusMap(card,link=false){
  $('toast').hidden=true;
  mapFocus=card?{id:card.id,kind:card.kind,link}:null;
  $('mapSearch').value='';
  paintMap();
  const target=link?$('mapReset'):card?$('mapDetails'):$('mapSearch');
  target.focus({preventScroll:true});
  if($('routeMap').getBoundingClientRect().top<0)window.scrollTo(0,0);
}

function paintMap(){
  const graph=$('routes');
  const infrastructure=mapMode==='infrastructure';
  const data=infrastructure?infrastructureData(snapshot):routeMapData(snapshot);
  const selected=mapFocus&&data[mapFocus.kind].find(r=>r.id===mapFocus.id);
  const linking=mapFocus?.link;
  const query=$('mapSearch').value.toLowerCase().trim();
  const matches=card=>[card.id,card.title,card.note,...(card.terms||[])].some(t=>t?.toLowerCase().includes(query));
  const columns=infrastructure?
    [{kind:'providers',title:msg("Провайдеры")},{kind:'groups',title:msg("Пулы ресурсов")},
      {kind:'nodes',title:msg("Узлы")},{kind:'models',title:msg("Модели")}]:
    [{kind:'keys',title:msg("Ключи")},{kind:'models',title:msg("Модели")},{kind:'nodes',title:msg("Узлы")}];
  const visible=new Set();
  if(selected){selected.selected=true;visible.add(selected)}
  if(linking){
    for(const model of data.models.filter(matches)){
      model.action=true;
      model.extra=model.granted?msg("Убрать доступ"):msg("Дать доступ");
      visible.add(model);
    }
  }else if(!selected){
    for(const {kind} of columns)for(const card of data[kind])if(matches(card))visible.add(card);
  }
  const paths=data.paths.filter(path=>linking?path[0]===selected&&visible.has(path[1]):path.some(card=>visible.has(card)));
  for(const path of paths)for(const item of path)visible.add(item);
  for(const column of columns)column.items=data[column.kind].filter(card=>visible.has(card));
  const compact=$('routeMap').compact[mapMode]&&!selected;
  graph.classList.toggle('infrastructure',infrastructure);
  graph.classList.toggle('condensed',compact);
  graph.classList.toggle('connecting',!!linking);
  $('mapCompact').hidden=!!selected;
  $('mapCompact').setAttribute('aria-pressed',String(compact));
  graph.chat=data.chats?.get(paths.find(p=>data.chats.has(p)));
  $('test').hidden=linking||!graph.chat;
  $('mapReset').hidden=!selected&&!query;
  $('mapDetails').hidden=!selected||linking;
  const help=$('mapHelp');
  const empty=!columns.some(c=>c.items.length);
  if(empty||linking&&!columns[1].items.length)help.textContent=query?msg("Совпадений нет."):msg("Нет опубликованных данных.");
  else if(linking)help.textContent=msg("Выберите модель, чтобы изменить доступ.")+' '+selected.title;
  else if(selected?.kind==='keys'&&!columns[1].items.length)help.textContent=msg("По этому ключу нет доступных моделей.");
  else if(selected)help.textContent=selected.tip;
  else if(infrastructure)help.textContent=msg("Провайдер определяет доступ по ключу. Пул ограничивает нагрузку на общее оборудование.");
  else help.textContent=snapshot.stand?msg("Выберите карточку, чтобы увидеть её маршруты."):
    msg("Перетащите плюс от ключа к модели или нажмите его и выберите модель.");
  $('mapLimit').textContent=!infrastructure&&snapshot.more_keys?msg("Последние 100 активных ключей"):'';
  graph.hidden=empty;
  graph.update(columns,paths);
}
// Policies contain three independent sets. Expanding one can also expose
// other routes, so preview the effective difference, not just the drop target.
function linkProposal(models,original,model,offer){
  const remove=mapGranted(original,model);
  const ids=new Set(original.models);
  if(remove)ids.delete(model.id);
  else ids.add(model.id);
  const policy={...original,models:[...ids]};
  if(!remove&&offer){
    policy.operations=[...new Set([...original.operations,offer.operation])];
    policy.providers=[...new Set([...original.providers,offer.provider])];
    if(!mapPrivate(offer))policy.private_only=false;
  }
  const changes=[];
  for(const entry of models){
    for(const o of entry.offers){
      if(allowedBy(original,entry,o)!==allowedBy(policy,entry,o))changes.push({entry,o});
    }
  }
  return {policy,changes};
}

function reviewLink(keyId,modelId){
  const key=snapshot.keys.find(k=>k.id===keyId);
  const model=snapshot.models.find(m=>m.id===modelId);
  if(!key||!model||snapshot.stand||key.enabled===false)return;
  const revision=snapshot.config.revision;
  const models=snapshot.models;
  const original=key.policy;
  const remove=mapGranted(original,model);
  if(remove&&original.models.length===1){
    toast(msg("У ключа должна остаться хотя бы одна модель."));
    return;
  }
  const add=linkProposal(models,original,model);
  const offers=model.offers.filter(mapAvailable);
  // Don't extend provider or operation grants when adding the model is sufficient.
  const choices=remove||add.changes.length?[]:offers.filter((o,i)=>offers.findIndex(other=>
    other.provider===o.provider&&other.operation===o.operation)===i);
  choices.sort((a,b)=>Number(mapPrivate(b))-Number(mapPrivate(a)));
  if(!remove&&!add.changes.length&&!choices.length)return toast(msg("Нет доступных моделей"));
  const label=remove?msg("Убрать доступ"):msg("Дать доступ");
  const proposal=()=>choices.length?linkProposal(models,original,model,choices[$('linkChoice')?.value??0]):add;
  const prompt=choices.length>1?'<label>'+msg("Провайдер и операция")+'<select id="linkChoice">'+
    options(choices.map((o,i)=>[String(i),o.provider+' · '+o.operation+(!mapPrivate(o)?' · '+msg("Внешний"):'')]),'0')+'</select></label>':'';
  form(label,'route','<div class="inset"><h3>'+esc(keyName(key))+'</h3>'+code(model.id)+'</div>'+prompt+
    '<div id="linkDiff" aria-live="polite"></div>'+
    '<label id="linkOutside" class="switchRow" hidden><input type="checkbox" id="linkConsent">'+
    '<span>'+msg("Внешняя обработка")+'<small>'+msg("Выбранные внешние провайдеры смогут получать содержимое запросов и IP клиента.")+'</small></span></label>'+
    reasonField(msg("Изменить доступ")),label,async()=>{
      const reason=readReason();
      if(!reason)return;
      const {policy,changes}=proposal();
      if(!remove&&changes.some(({o})=>!mapPrivate(o))&&!$('linkConsent').checked)
        return feedback(msg("Подтвердите внешнюю обработку или снимите выбор внешнего провайдера."),$('linkConsent'));
      await api(admin+'keys/'+encodeURIComponent(key.id)+'/settings',{
        previous:{policy:original,expires_at:key.expires},settings:{policy,expires_at:key.expires},reason
      },revision);
      if($('routeMap')&&page==='map'){
        mapFocus={kind:'keys',id:key.id};
        $('mapSearch').value='';
      }
      await complete(msg("Настройки ключа сохранены"));
    },{danger:remove});
  function preview(){
    const {policy,changes}=proposal();
    const outside=!remove&&changes.some(({o})=>!mapPrivate(o));
    $('linkConsent').checked=false;
    $('linkConsent').required=outside;
    $('linkOutside').hidden=!outside;
    const expanded=[];
    if(policy.providers.length>original.providers.length)expanded.push(msg("Провайдер")+' + '+policy.providers.at(-1));
    if(policy.operations.length>original.operations.length)expanded.push(msg("Операция")+' + '+policy.operations.at(-1));
    if(original.private_only&&!policy.private_only)expanded.push(msg("Снимается ограничение частной сети для всего ключа."));
    const extra=changes.some(({entry})=>entry!==model);
    $('linkDiff').innerHTML=expanded.map(t=>'<p class="warn">'+esc(t)+'</p>').join('')+
      (extra?'<p class="warn">'+msg("Откроются маршруты и к другим моделям.")+'</p>':'')+
      '<ul>'+changes.map(({entry,o})=>'<li>'+(extra?code(entry.id):'')+
        code(o.provider+' · '+nodeLabel(o.node)+' · '+o.operation)+
        (mapPrivate(o)?'':' <strong>'+msg("Внешний")+'</strong>')+'</li>').join('')+'</ul>';
  }
  if(choices.length>1)$('linkChoice').onchange=preview;
  preview();
}
