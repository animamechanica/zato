const assert=require('node:assert/strict');
const {op,admin,digest,browser:engine}=JSON.parse(require('node:fs').readFileSync(0,'utf-8'));

(async()=>{
  const browser=await require('playwright')[engine].launch();
  try{
    const page=await browser.newPage({locale:'ru-RU',viewport:{width:390,height:844},reducedMotion:'reduce'});
    const errors=[];
    page.on('pageerror',e=>errors.push(e.message));
    page.setDefaultTimeout(10000);
    const shot=async name=>{
      await page.evaluate(()=>document.fonts.ready);
      assert(await page.locator('#modal').evaluate(m=>m.scrollWidth<=m.clientWidth),name);
      if(process.env.ZATO_SHOTS==='-')console.log('PNG',name,(await page.screenshot()).toString('base64'));
    };
    const submit=()=>page.press('#submit','Enter');
    const staged=async value=>{
      await page.click('#action');
      await page.click('#staged');
      await page.selectOption('#package',value);
      await submit();
      await page.waitForSelector('#edit h3');
    };
    await page.goto(admin+'/#nodes');
    await page.fill('#token',op);
    await page.press('#token','Enter');
    for(const lang of ['ru','en']){
      const ru=lang==='ru';
      if(!ru){
        await Promise.all([page.waitForEvent('load'),page.selectOption('#language',lang)]);
        await page.click('#theme');
      }
      await page.click('nav a[href="#nodes"]');
      // Selecting a private model must not enumerate the rest of the gateway.
      const home=page.locator('tr[data-section=nodes]').filter({hasText:'a-01'});
      await home.locator('.scanNode').click();
      await page.locator('#inventoryRows [data-link]').first().click();
      await submit();
      await page.getByText(ru?'Проверка пройдена':'Check passed',{exact:true}).waitFor();
      assert.doesNotMatch(await page.textContent('#edit'),/neuraldeep|b-01|chat\/|pyannote/);
      assert.equal(await page.locator('#edit .ui-aliases,#edit .ui-notice.warning').count(),0);
      await shot(lang+'-private-390');
      await page.keyboard.press('Escape');
      await staged({index:1});
      assert.equal(await page.locator('#edit .ui-aliases,#edit .ui-notice.warning,#edit .nodeInfo:not(:has(#trial))').count(),0);
      await page.keyboard.press('Escape');
      await staged(digest);
      const rows=page.locator('.ui-alias');
      assert.equal(await rows.count(),3);
      assert.equal(await page.locator('.ui-aliases').getByText('chat/unlim').count(),0);
      assert.deepEqual(await rows.first().locator('dd code').allTextContents(),
        ['demo/chat@r1','sample-cloud/qwen3.6-unlim-noreason']);
      assert.deepEqual(await rows.locator('.ui-badge').allTextContents(),ru?
        ['Изменится','Удалится','Добавится']:['Changed','Will be removed','Added']);
      assert.match(await page.innerText('#edit .ui-notice.warning strong'),/ · b$/);
      assert(await page.locator('#acceptChanges').evaluate(el=>!el.validity.valid));
      for(const width of [390,320,1366]){
        await page.setViewportSize({width,height:844});
        await page.locator('.ui-aliases').evaluate(e=>e.scrollIntoView({block:'center'}));
        await shot(lang+'-aliases-'+width);
      }
      await page.locator('#edit .metricDetails summary').first().press('Enter');
      assert(await page.locator('#edit .metricDetails[open]').count());
      await page.keyboard.press('Escape');
      await page.setViewportSize({width:390,height:844});
    }
    assert.deepEqual(errors,[]);
    console.log('PASS',engine,'RU/EN private probe, unchanged package, alias changes, external provider and rights');
  }finally{await browser.close()}
})().catch(err=>{console.error(err.message.slice(0,420));process.exit(1)});
