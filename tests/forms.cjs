const playwright=require('playwright');
const assert=require('node:assert/strict');
const fs=require('node:fs');
const {op,admin,data,digest,browser:engine}=JSON.parse(fs.readFileSync(0,'utf-8'));

async function run(page) {
  const errors=[];
  page.on('pageerror',err=>errors.push(err.message));
  page.on('request',req=>{
    const url=new URL(req.url());
    if(!['http:','https:'].includes(url.protocol))return;
    if(![admin,data].includes(url.origin)||url.href.includes(op))errors.push('unexpected URL');
    if(url.origin===data && req.headers().authorization?.includes(op))errors.push('operator on data');
  });
  const click=id=>page.locator('#'+id).click();
  const shown=selector=>page.locator(selector).first().waitFor();
  const shot=async name=>{
    await page.evaluate(()=>document.fonts.ready);
    const overflow=await page.evaluate(()=>{
      const modal=document.getElementById('modal');
      return Math.max(document.documentElement.scrollWidth-window.innerWidth,
        modal.open ? modal.scrollWidth-modal.clientWidth:0);
    });
    assert.equal(overflow,0,'horizontal overflow '+name);
    if(process.env.ZATO_SHOTS==='-'){
      const buffer=await page.screenshot({animations:'disabled'});
      console.log('PNG',name,buffer.toString('base64'));
    }else if(process.env.ZATO_SHOTS){
      await page.screenshot({path:process.env.ZATO_SHOTS+'/'+name+'.png',animations:'disabled'});
    }
  };
  const nav=async name=>{
    await page.click('nav a[href="#'+name+'"]');
    await shown('nav a[aria-current][href="#'+name+'"]');
  };
  page.setDefaultTimeout(10000);
  await page.goto(admin+'/ui');
  await shown('.kit');
  await shot('kit-desktop');
  await page.fill('#client','нельзя');
  await shown('#client[aria-invalid=true]');
  await click('resetKit');
  await click('preview');
  await shown('dialog[open]');
  await page.keyboard.press('Escape');
  await page.setViewportSize({width:390,height:844});
  await page.emulateMedia({reducedMotion:'reduce'});
  await shot('kit-mobile');
  await page.goto(admin);
  await shown('#login');
  await shot('signin-mobile');
  await page.setViewportSize({width:1366,height:800});
  await page.emulateMedia({reducedMotion:'no-preference'});
  await shown('#login');
  await shot('signin');
  const fonts=await page.evaluate(()=>[...document.fonts].filter(f=>f.status==='loaded').map(f=>f.family));
  assert(fonts.includes('Manrope')&&fonts.includes('Nunito'));
  await page.fill('#token','op_'+'0'.repeat(32)+'.'+'1'.repeat(64));
  await page.click('#login .primary');
  await shown('#loginError');
  assert(!await page.locator('#workspace').isVisible());
  await page.setInputFiles('#operatorFile',{name:'operator.key',mimeType:'application/json',
    buffer:Buffer.from(JSON.stringify({secret:op}))});
  await shown('#workspace');
  assert.equal(await page.innerText('#environment'),'Admin API');
  await shot('home');
  await click('action');
  await shown('#tenant');
  await shot('issue');
  await page.fill('#tenant','browser-client');
  await page.selectOption('#expiry','7');
  await page.click('[data-step="1"]');
  assert.equal(await page.inputValue('#parallel'),'2');
  await page.uncheck('[name=models]');
  await click('submit');
  await shown('#feedback');
  await page.check('[name=models]');
  await click('submit');
  await shown('#secret');
  assert.match(await page.inputValue('#secret'),/^zk_/);
  const download=page.waitForEvent('download');
  await click('saveKey');
  const file=await download;
  assert.equal(file.suggestedFilename(),'browser-client.key');
  await click('tryKey');
  await shown('#prompt');
  assert.equal(await page.locator('#secret').count(),0);
  await page.fill('#prompt','browser-fixture');
  await page.selectOption('#deployment','a-01');
  await shot('chat');
  await click('submit');
  await shown('#answer:not(:empty)');
  assert.equal(await page.innerText('#answer'),'ok');
  await page.keyboard.press('Escape');
  await shown('tr[data-section=requests]');
  await click('test');
  await shown('#plan .ok');
  assert.equal(await page.locator('#run').count(),0);
  await shot('preview');
  await click('toChat');
  await page.setInputFiles('#dataFile',await file.path());
  await page.waitForFunction(()=>document.getElementById('dataKey').value.startsWith('zk_'));
  await page.keyboard.press('Escape');
  await nav('keys');
  await page.locator('tbody .more').first().click();
  await click('manage');
  await page.fill('#reason','Тест ротации');
  await shot('revoke');
  await click('submit');
  await shown('#view .empty');
  await nav('nodes');
  await page.locator('tbody .more').first().click();
  await click('manage');
  await shown('#edit p.warn');
  await page.fill('#reason','Проверка');
  await click('submit');
  await shown('tbody .warn');
  await page.locator('tbody .more').first().click();
  await click('manage');
  await click('submit');
  await shown('#edit .inset');
  await shot('reactivate');
  await click('submit');
  await page.getByText('Активна конфигурация',{exact:false}).waitFor();
  await click('action');
  await page.fill('#digest','0'.repeat(64));
  await click('submit');
  await shown('#feedback');
  await page.selectOption('#package',digest);
  assert.equal(await page.inputValue('#digest'),digest);
  await click('submit');
  await page.getByText('Новый',{exact:true}).waitFor();
  await shot('config');
  await click('submit');
  await page.locator('tr[data-section=nodes]').nth(1).waitFor();
  await click('theme');
  await nav('keys');
  await click('action');
  await shot('dark');
  for(const width of [320,375,390,430,690,760,1024]){
    await page.setViewportSize({width,height:780});
    await shot('issue-'+width);
  }
  await page.fill('#tenant','audio-client');
  await page.uncheck('[name=operations][value="llm.chat"]');
  await page.check('[name=operations][value="audio.transcribe"]');
  await click('submit');
  await shown('#feedback');
  await page.uncheck('[name=models][value="demo/chat@r1"]');
  await page.check('[name=models][value="demo/stt@r1"]');
  await click('submit');
  await shown('#secret');
  assert(!await page.locator('#tryKey').isVisible());
  await click('finish');
  await page.locator('tbody .more').first().click();
  assert.match(await page.innerText('#detail'),/audio\.transcribe/);
  await click('manage');
  await page.fill('#reason','Тест доступа к аудио');
  await click('submit');
  await shown('#view .empty');
  await click('logout');
  await shown('#login');
  assert.equal(await page.inputValue('#token'),'');
  assert.equal(await page.locator('#detail textarea').count(),0);
  assert.equal(await page.evaluate(()=>localStorage.length+sessionStorage.length),0);
  await page.reload();
  await shown('#login');
  await page.fill('#token',op);
  await page.click('#login .primary');
  await shown('#workspace');
  assert.deepEqual(errors,[]);
  console.log('PASS /ui, fonts, sign-in, scope, download, Chat, preview, revoke, drain, resume, stage, scoped audio key, 2 themes, 8 widths, logout');
}

(async()=>{
  const browser=await playwright[engine].launch();
  try {
    await run(await browser.newPage({viewport:{width:1366,height:800}}));
  } finally {await browser.close()}
})().catch(err=>{console.error(err.message);process.exitCode=1});
