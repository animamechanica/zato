// Exercise column sizing with realistic ID lengths on the disposable console.
const {readFileSync}=require('node:fs');
const assert=require('node:assert/strict');
const {op,admin,browser:engine}=JSON.parse(readFileSync(0,'utf-8'));
const titles={ru:'Узлы',en:'Nodes',de:'Knoten',es:'Nodos',ja:'ノード',zh:'节点',fr:'Nœuds',pt:'Nós'};
const ids=['speech/multilingual','qwen3.8-flash-next@ud-q4-k-xl',
  'pyannote/wespeaker-voxceleb-resnet34-LM','lab260/redimnet2-plus',
  'google/embeddinggemma-2@q8-0','sample-cloud/qwen3.6-unlim-noreason'];
const aliases=[['asr/studio'],['chat/default'],['speaker/wespeaker'],['speaker/redimnet'],
  ['embed/studio','google/embeddinggemma-2'],['chat/unlim']];
const nodeNames=['speech','workstation','scoring','embeddinggemma','sample-cloud','mini-pc'];
const policy={models:ids.slice(0,4),providers:['home','studio'],operations:['llm.chat','audio.transcribe'],
  private_only:true,max_inflight:2};

async function checkLanguagePreferences(browser){
  const page=await browser.newPage({locale:'de-AT',viewport:{width:390,height:840}});
  const expectLanguage=async (path,lang)=>{
    await page.goto(admin+path);
    await page.waitForSelector(path.startsWith('/ui')?'#sampleHours button':'#token');
    assert.equal(await page.inputValue('#language'),lang,path);
  };
  await expectLanguage('/','de');
  await page.addInitScript(()=>{
    const prefs=sessionStorage.getItem('test.languages');
    if(prefs)Object.defineProperty(navigator,'languages',{value:JSON.parse(prefs)});
  });
  const preferences=langs=>page.evaluate(list=>
    sessionStorage.setItem('test.languages',JSON.stringify(list)),langs);
  await preferences(['it-IT','es-MX','fr-CA']);
  await expectLanguage('/ui','es');
  await preferences(['it-IT','nl-NL']);
  await expectLanguage('/?lang=invalid','en');
  assert.equal(await page.evaluate(()=>localStorage.getItem('zato.language')),null);
  await Promise.all([page.waitForEvent('load'),page.selectOption('#language','ru')]);
  await page.waitForSelector('#token');
  assert.equal(await page.inputValue('#language'),'ru');
  await expectLanguage('/ui?lang=fr-CA','fr');
  await expectLanguage('/ui','ru');
  await expectLanguage('/','ru');
  await page.close();
}

function fixture(data){
  data.keys=[{tenant:'local-private',id:'zk_'+'a'.repeat(32),policy},
    {tenant:'upstream-testing',id:'zk_'+'b'.repeat(32),expires:2000000000,
      policy:{...policy,models:ids.slice(-1),providers:['sample-cloud'],gateway:true}},
    {tenant:'local-analyst',id:'zk_'+'c'.repeat(32),
      policy:{...policy,models:ids.slice(2),providers:['home','studio','scoring']}}];
  data.nodes=nodeNames.map((id,i)=>({...data.nodes[0],id,provider:['studio','home','scoring','studio','sample-cloud','mini-pc'][i],
    capacity_group:id,state:i===1?'closed':'ready',external:i===4,discovery:{changes:i===2?10:0}}));
  data.models=ids.map((id,i)=>({...data.models[0],id,aliases:aliases[i],revision:'r'.repeat(64)}));
  data.requests=ids.map((model,i)=>({model,id:'request-'+i,at:1750000000000,node:nodeNames[i%nodeNames.length],
    code:200,ms:12345,gateway_ms:6.816,outcome:'ok',usage:{complete:true,prompt_tokens:12345}}));
  return data;
}

(async()=>{
  const browser=await require('playwright')[engine].launch();
  try{
    await checkLanguagePreferences(browser);
    const page=await browser.newPage({locale:'ru-RU',reducedMotion:'reduce'});
    const failures=[];
    page.on('pageerror',e=>failures.push(e.message));
    page.setDefaultTimeout(5000);
    await page.route(admin+'/admin/v1/console',async route=>{
      if(!route.request().headers().authorization)return route.continue();
      const data=await (await route.fetch()).json();
      await route.fulfill({json:fixture(data)});
    });
    await page.route(admin+'/admin/v1/analytics',async route=>{
      const data=await (await route.fetch()).json();
      const stats={...data.total,requests:12345,errors:13,input:1234567,output:123456,
        p95_ms:12345,gateway_p95_ms:6.816,hit_rate:.8547};
      data.groups=ids.slice(1,3).map(label=>({label,stats}));
      data.series[data.series.length-1]=stats;
      data.metrics={gateway_ms:[6816,1000],'service.diarization_ms':[123456789,12345]};
      await route.fulfill({json:data});
    });
    const check=async name=>{
      const issues=await page.evaluate(async()=>{
        // Let resize observers position the segmented control before measuring.
        await new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve)));
        await document.fonts.ready;
        const issues=[];
        if(document.documentElement.lang!=='ru'){
          for(const el of document.querySelectorAll('#workspace,.kit,#panel:not([hidden]),#login:not([hidden])')){
            if(!el.getClientRects().length||el.closest('[hidden]'))continue;
            const copy=el.innerText.split('\n').filter(line=>line.trim()!=='Русский').join(' ');
            const untranslated=copy.match(/[а-яё]+/ig);
            if(untranslated)issues.push('untranslated '+untranslated.slice(0,5).join(' '));
          }
        }
        const select=document.querySelector('#chooseMetric');
        if(select){
          const box=select.getBoundingClientRect();
          const peak=select.nextElementSibling.getBoundingClientRect();
          if(box.right>peak.left&&box.bottom>peak.top)issues.push('chart value covered');
        }
        const selector='html,.sheet,.stat,#panel:not([hidden]),th,td,.commands,.nodes td strong';
        for(const el of document.querySelectorAll(selector)){
          if(!el.clientWidth)continue;
          if(el.scrollWidth>el.clientWidth+1)issues.push(el.tagName+' '+el.className+' overflow '+(el.scrollWidth-el.clientWidth));
          if(el.matches('th,.requests td:first-child,.keys td:nth-child(4),.nodes td strong')){
            const range=document.createRange();
            range.selectNodeContents(el);
            if(range.getBoundingClientRect().height>22&&!el.querySelector('button'))issues.push(el.innerText);
          }
        }
        return issues;
      });
      if(issues.length)failures.push(name+' '+issues.join(', '));
      if(process.env.ZATO_SHOTS==='-'&&
          (/ru-(1234|390|320|1024|717|450|600)-/.test(name)||/-(390|1234)-(nodes|kit|login)$/.test(name))){
        console.log('PNG',name,(await page.screenshot({animations:'disabled'})).toString('base64'));
      }
    };
    const langs=Object.keys(titles);
    await page.setViewportSize({width:390,height:840});
    for(const lang of langs){
      const locale=({zh:'zh-CN',pt:'pt-BR'})[lang]||lang;
      await page.goto(admin+'/?lang='+locale);
      await page.waitForSelector('#token');
      assert.equal(await page.inputValue('#language'),lang);
      assert.equal(await page.getAttribute('html','lang'),locale);
      assert.equal(await page.evaluate(()=>localStorage.getItem('zato.language')),null);
      await check(lang+'-390-login');
      await page.goto(admin+'/ui?lang='+lang);
      await page.waitForSelector('#sampleHours button');
      await page.click('#resetKit');
      assert.equal(await page.inputValue('#language'),lang);
      assert.equal(await page.locator('#language option').count(),langs.length);
      await page.evaluate(()=>window.scrollTo(0,0));
      await check(lang+'-390-kit');
    }
    await page.goto(admin+'/?lang=invalid');
    await page.fill('#token',op);
    assert.equal(await page.inputValue('#language'),'ru');
    await page.press('#token','Enter');
    await page.waitForSelector('#workspace');
    for(const lang of langs){
      const initial=lang==='ru'||lang==='en';
      if(lang!=='ru'){
        await Promise.all([page.waitForEvent('load'),page.selectOption('#language',lang)]);
        await page.waitForSelector('#workspace');
        assert.equal(await page.inputValue('#language'),lang);
        assert.equal(new URL(page.url()).hash,'#analytics');
        assert.equal(await page.evaluate(()=>localStorage.getItem('zato.language')),lang);
      }
      for(const section of ['keys','overview','nodes','models','requests','analytics']){
        await page.click('nav a[href="#'+section+'"]');
        await page.waitForSelector('nav a[aria-current][href="#'+section+'"]');
        if(section==='analytics'){
          await page.click('[data-group=model]');
          await page.waitForSelector('#report:not([aria-busy]) .drill');
          await page.click('#extra summary');
        }else await page.waitForSelector('tr[data-section='+(section==='overview'?'nodes':section)+']');
        if(section==='overview'){
          assert.equal(await page.locator('.nodes tbody tr').count(),5);
          assert.equal(await page.locator('.nodes button').count(),5);
          assert.equal(await page.locator('.nodes .scanNode,.nodes .editNode,.scanAll:visible').count(),0);
          if(initial)assert.equal(await page.innerText('.sectionHead a[href="#nodes"]'),lang==='ru'?'Показать все 6':'View all 6');
        }
        if(section==='nodes'){
          assert.equal(await page.locator('.nodes .scanNode.ghost').count(),6);
          assert.equal(await page.locator('.nodes .editNode').count(),0);
          assert.equal(await page.locator('.commands button:visible').count(),2);
          assert.equal(await page.innerText('#pageTitle'),titles[lang]);
          if(initial)assert.equal(await page.innerText('.commands .scanAll'),lang==='ru'?'Обновить модели':'Refresh models');
        }
        for(const width of initial?[1440,1234,1024,937,887,768,757,717,712,600,559,480,450,390,370,320]:[1440,1234,1024,768,600,390,320]){
          await page.setViewportSize({width,height:840});
          if(section==='analytics')await page.locator('.split').evaluate(e=>e.scrollIntoView({block:'center'}));
          await check(lang+'-'+width+'-'+section);
          if(section==='keys'&&width===390){
            await page.click('#action');
            await page.press('#tenant','Enter');
            await page.waitForSelector('#tenant[aria-invalid=true]');
            assert.equal(await page.innerText('#fieldError'),await page.evaluate(()=>msg('Заполните поле.')));
            await check(lang+'-390-new-key');
            await page.fill('#tenant','new-client');
            assert.equal(await page.locator('#fieldError').count(),0);
            await page.keyboard.press('Escape');
          }
          if(section==='overview'||section==='nodes'){
            const external=page.locator('.nodes tbody tr').filter({hasText:'sample-cloud'});
            const label=lang==='ru'?'Внешний':'External';
            if(initial)assert.equal(await external.locator('small:visible').filter({hasText:label}).count(),1);
            if(width===1234)assert.equal(await page.locator('.nodes th:nth-child(4)').isVisible(),section==='nodes');
            if(width===390)assert.equal(await page.locator('.nodes thead').isVisible(),false);
          }
          if(section==='keys'&&[1234,390].includes(width)){
            const preview=page.locator(width===390?'.modelCount:visible':'.ui-list-preview .ui-badge:visible').first();
            assert.equal(await preview.innerText(),width===390?'4':'+3');
            await page.locator('tbody .more').first().press('Enter');
            await page.waitForSelector('#panel:not([hidden])');
            const details=await page.innerText('#detail');
            for(const model of policy.models)assert(details.includes(model));
            if(initial)assert(details.includes(lang==='ru'?'Бессрочно':'Never'));
            await check(lang+'-'+width+'-detail');
            await page.keyboard.press('Escape');
          }
        }
      }
    }
    await page.goto(admin+'/ui');
    await page.waitForSelector('#sampleHours button');
    assert.equal(await page.inputValue('#language'),langs.at(-1));
    await page.route('**/ui/locales/de.json',route=>route.abort());
    await page.goto(admin+'/?lang=de#nodes');
    await page.waitForSelector('#workspace');
    assert.equal(await page.innerText('#pageTitle'),titles.ru);
    assert.equal(await page.evaluate(()=>localStorage.getItem('zato.language')),langs.at(-1));
    assert.deepEqual(failures,[]);
    console.log('PASS '+engine+' '+langs.join('/')+', long IDs, key details and all six screens');
  }finally{await browser.close()}
})().catch(err=>{console.error(err.message);process.exit(1)});
