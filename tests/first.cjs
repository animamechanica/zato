const assert=require('node:assert/strict');
const playwright=require('playwright');
const {op,admin,digest:{origin},browser:engine}=JSON.parse(require('node:fs').readFileSync(0,'utf-8'));

(async()=>{
  const browser=await playwright[engine].launch();
  try{
    const page=await browser.newPage({locale:'ru-RU',viewport:{width:390,height:844},reducedMotion:'reduce'});
    const errors=[];
    page.on('pageerror',e=>errors.push(e.message));
    page.setDefaultTimeout(7500);
    const shot=async name=>{
      await page.evaluate(()=>document.fonts.ready);
      assert(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth&&
        [...document.querySelectorAll('#panel:not([hidden])')].every(m=>m.scrollWidth<=m.clientWidth)),name);
      if(process.env.ZATO_SHOTS==='-')console.log('PNG',name.replaceAll('.','-'),(await page.screenshot()).toString('base64'));
    };
    const publish=async (name,label,model)=>{
      await page.click('#submit');
      await page.getByText('Проверка пройдена',{exact:true}).waitFor();
      const summary=await page.locator('#edit .inset').filter({hasText:'Проверка пройдена'}).innerText();
      for(const field of ['local',model,label])assert(summary.split(/\s*·\s*|\n/).includes(field),field);
      if(label==='Озвучить текст'){
        await page.locator('#edit details:has-text("Параметры запроса") summary').click();
        assert.match(await page.innerText('#edit'),/Голос · test/);
        assert.match(await page.innerText('#edit'),/5.000 символов/);
      }
      await shot(name);
      await page.click('#submit');
      await page.locator('#panel').waitFor({state:'hidden'});
      await page.locator('tr[data-section=nodes]').first().waitFor();
    };
    await page.goto(admin+'/#nodes');
    await page.locator("#pickFile").waitFor();
    await page.setInputFiles('#operatorFile',{name:'operator.key',mimeType:'text/plain',buffer:Buffer.from(op)});
    await page.click('nav a[href="#nodes"]');
    await shot('first-empty');
    await page.click('#action');
    await page.fill('#serverUrl',origin);
    await page.fill('#serverId','local');
    assert(await page.isHidden('#serverProvider'));
    assert.equal(await page.inputValue('#serverProvider'),'');
    await shot('first-node');
    await page.click('#submit');
    await page.selectOption('#linkModel','tiny');
    await publish('first-chat','Chat','tiny');
    await page.waitForSelector('#poolLink');
    assert(await page.isHidden('#poolNav'));
    await page.click('#action');
    await page.fill('#serverUrl',origin);
    await page.fill('#serverId','worker');
    await page.click('#providerSettings summary');
    await page.selectOption('#serverProvider','new');
    await page.fill('#providerId','bad name');
    await page.click('#submit');
    await page.waitForSelector('#providerId[aria-invalid=true]');
    await page.selectOption('#serverProvider','reuse:local');
    assert(await page.isHidden('#serverOwner'));
    const scan=page.waitForRequest(r=>r.url().endsWith('/connect'));
    await page.click('#submit');
    const body=(await scan).postDataJSON();
    assert.equal(body.provider,'local');
    assert.equal(body.owner,undefined);
    await page.waitForSelector('#linkModel');
    await page.click('#cancel');
    assert.equal(await page.inputValue('#serverProvider'),'reuse:local');
    await page.locator('#providerSettings').evaluate(el=>el.scrollIntoView({block:'center'}));
    await shot('first-reuse');
    await page.click('#cancel');
    for(const [name,operation,label] of [
      ['silero-vad','audio.vad','Найти участки речи'],
      ['nemotron-3-diarization','audio.diarize','Разделить по говорящим'],
      ['tiny-voice','audio.speak','Озвучить текст']
    ]){
      await page.click('.scanNode');
      const row=page.locator('#inventoryRows .inset').filter({hasText:name});
      await row.locator('[data-link]').click();
      assert.equal(await page.inputValue('#linkOperation'),operation);
      assert.equal(await page.inputValue('#publicModel'),name);
      if(operation==='audio.speak'){
        await page.fill('#probeVoice','test');
        await page.fill('#probeChars','5000');
      }
      await shot('first-'+operation);
      await publish('first-review-'+operation,label,name);
    }
    await page.click('nav a[href="#keys"]');
    await page.click('#action');
    await page.fill('#tenant','guest');
    await page.click('#selectAllModels');
    assert(await page.isHidden('#edit [name=providers]'));
    assert.equal(await page.locator('#edit [name=providers]:checked').count(),1);
    await page.click('#submit');
    await page.locator('#secret').waitFor();
    await page.getByText('Как подключиться',{exact:true}).click();
    assert.equal(await page.inputValue('#entry'),'https://guest.invalid:4433');
    const card=await page.locator('div.formGroup:has(#entry)').innerText();
    assert(card.includes('audio.vad')&&!card.includes('zk_')&&!card.includes('127.0.0.1'));
    assert.deepEqual(errors,[]);
    console.log('PASS',engine,'first install, Chat, both audio probes, review, publication, guest card');
  }finally{await browser.close()}
})().catch(err=>{console.error(err.message.slice(0,320));process.exit(1)});
