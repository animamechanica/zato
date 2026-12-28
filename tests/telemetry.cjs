const assert=require('node:assert/strict');
const {op,admin,browser:engine}=JSON.parse(require('node:fs').readFileSync(0,'utf-8'));

(async()=>{
  const browser=await require('playwright')[engine].launch();
  try{
    const page=await browser.newPage({locale:'ru-RU',viewport:{width:1366,height:840},reducedMotion:'reduce',hasTouch:true});
    const errors=[];
    page.on('pageerror',e=>errors.push(e.message));
    page.setDefaultTimeout(6000);
    let stale=false,scenario=0,compareApps=true;
    await page.route(admin+'/admin/v1/console',async route=>{
      if(!stale)return route.continue();
      const data=await (await route.fetch()).json();
      delete data.nodes.find(n=>n.id==='a-01').telemetry;
      await route.fulfill({json:data});
    });
    // Keep service samples live. Supply a deterministic, sparse history with
    // both short and long event labels, including an observed duration of 0.
    await page.route(admin+'/admin/v1/analytics',async route=>{
      if(compareApps)return route.continue();
      const data=await (await route.fetch()).json();
      const metrics={gateway_ms:[40.32,7],upstream_ms:[5678,7],'service.diarization_ms':[360,2],'gufo.queue_ms':[0,1],
        'gufo.completion_tokens_per_second':[117,2],'service.audio_seconds':[50,2]};
      const values={requests:7,errors:1,gateway_samples:7,gateway_p50_ms:3.47,gateway_p95_ms:6.816,metrics,
        gateway_ttft_p50_ms:.72,gateway_ttft_p95_ms:1.215,gateway_ttft_samples:5,
        gateway_stream_samples:5,sse_events:2080,gateway_ms_per_1k_events:12.45,
        cache_samples:7,cache_input:1000,cached:850,cache_coverage:1,hit_rate:.85};
      Object.assign(data.total,values);
      data.metrics=metrics;
      // Disjoint runs, a measured zero and a single observation.
      [4,5,3,6,8,2,null,4,5,6,4,8,7,5,2,4,8,5,null,3,null,6,3,8,4,7,8,6,3,5].forEach((n,i)=>{
        if(n===null)return;
        Object.assign(data.series.at(i-30),{requests:n,quality:{state:'complete'},cache_samples:n,hit_rate:i===19?0:n/10,
          gateway_samples:n,gateway_p95_ms:i===19?0:n/2});
      });
      Object.assign(data.series.at(-5),values);
      data.events=[{at:data.end-5*data.step,action:'config.activate',revision:18},
        {at:data.end-3*data.step,action:'deployment.settings',revision:42,
          node:'long-node-name-'+'a'.repeat(48),max_inflight:9,timeout_secs:100}];
      data.filters.tenant=['alice'];
      if(scenario){
        const c=data.comparison;
        c.covered_ms.fill((c.until-c.from)/2);
        c.lost=[0,scenario===4?1:0];
        c.previous={requests:150,gateway_samples:150,upstream_samples:150,
          gateway_p95_ms:4,upstream_p95_ms:120,cache_samples:120};
        c.current={...c.previous,gateway_p95_ms:scenario===1||scenario===4?45:4,
          upstream_p95_ms:scenario===2?260:120};
        c.previous_metrics={long_input:[1,150]};
        c.current_metrics={long_input:[scenario===3?70:1,150]};
      }
      data.filters.node=['c-01']; // a and b have telemetry but no gateway traffic
      data.heatmap={unplaced:2,hours:Array.from({length:24},(_,i)=>[data.end-(i+1)*3600000,1+i%9])};
      data.cache_comparison=['demo-a','demo-b','app-c'].map((app,i)=>({app,operation:'llm.chat',node:'a-01',model:'demo/chat',revision:'r1',
        min_tokens:i===2?4096:1024,stats:{input:12000,cached:8000-i*250,uncached:4000+i*250,samples:6,
          ttft_p50_ms:31,ttft_p95_ms:94,ttft_samples:i?0:4}}));
      data.performance=[
        {model:'demo/chat',operation:'llm.chat',revision:'r1',p50_ms:120,p95_ms:414,calls:8,generation:[120,4]},
        {model:'demo/chat',operation:'llm.chat',revision:'r2',p50_ms:80,p95_ms:290,calls:7,generation:[400,8]},
        {model:'voice/'+'long-name-'.repeat(7),operation:'audio.diarize',revision:'audio',p50_ms:658,p95_ms:935,calls:3}
      ];
      await route.fulfill({json:data});
    });
    const shot=async label=>{
      assert(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),label);
      if(process.env.ZATO_SHOTS==='-')console.log('PNG',label,(await page.screenshot()).toString('base64'));
    };
    const geometry=()=>page.evaluate(()=>Array.from(document.querySelectorAll('.plot,.plot svg,.split'),el=>{
      const {x,y,width,height}=el.getBoundingClientRect();
      return [x,y+scrollY,width,height];
    }));
    await page.goto(admin+'/#analytics');
    await page.fill('#token',op);
    await page.press('#token','Enter');
    // Two actual applications share one key. Only the charts and totals
    // narrow to one app. The table still lets us switch or clear in place.
    const ready=()=>page.waitForSelector('#report:not([aria-busy])');
    await ready();
    const focusFits=tab=>tab.evaluate(link=>{
      const nav=link.closest('nav').getBoundingClientRect(),box=link.getBoundingClientRect();
      const style=getComputedStyle(link),ring=parseFloat(style.outlineWidth)+parseFloat(style.outlineOffset);
      return link.matches(':focus-visible')&&ring>0&&Math.min(box.left-nav.left,nav.right-box.right,
        box.top-nav.top,nav.bottom-box.bottom)>=ring;
    });
    await page.locator(await page.isVisible('#poolNav')?'#poolNav':'nav a[href="#map"]').focus();
    await page.keyboard.press('Tab');
    assert(await focusFits(page.locator('#statsLink')),'sidebar must leave space for the keyboard focus ring');
    await page.selectOption('#period','6');
    await ready();
    await page.selectOption('#by-tenant','test');
    await ready();
    await page.click('[data-group=app]');
    await ready();
    const footer=page.locator('.split tfoot');
    const totalCalls=footer.locator('td').first();
    assert.equal(await footer.locator('th[scope=row]').innerText(),'Итого');
    assert.equal(await totalCalls.innerText(),'3');
    assert.equal(await footer.locator('button').count(),0);
    const notes=page.locator('.drill[data-label=notes]');
    await notes.press('Enter');
    await ready();
    assert.equal(await page.innerText('#requestCount'),'2');
    assert.equal(await page.locator('.drill').count(),2);
    assert.equal(await totalCalls.innerText(),'3');
    await footer.click();
    assert.equal(await page.inputValue('#by-app'),'notes');
    await notes.focus();
    assert.equal(await notes.getAttribute('aria-pressed'),'true');
    assert(await notes.evaluate(el=>el===document.activeElement));
    await shot('app-filter');
    await page.keyboard.press('Enter');
    await ready();
    assert.equal(await page.inputValue('#by-app'),'');
    assert.equal(await page.innerText('#requestCount'),'3');
    await page.setViewportSize({width:390,height:840});
    await notes.tap();
    await ready();
    await page.locator('.drill[data-label=editor]').tap();
    await ready();
    assert.equal(await page.innerText('#requestCount'),'1');
    assert.equal(await page.inputValue('#by-app'),'editor');
    assert.equal(await totalCalls.innerText(),'3');
    assert(await footer.locator('th').isVisible());
    assert(await footer.locator('.compactTime').isVisible());
    await page.evaluate(()=>refresh());
    await ready();
    await page.locator('.split').evaluate(el=>el.scrollIntoView({block:'center'}));
    const beforeTabs=await page.evaluate(()=>scrollY);
    const [firstTab,...tabs]=await page.locator('nav a:visible,nav button:visible').all();
    await firstTab.focus();
    for(const tab of tabs){
      await page.keyboard.press('Tab');
      assert(await focusFits(tab),'horizontal navigation must reveal the whole focused tab');
    }
    assert.equal(await page.evaluate(()=>scrollY),beforeTabs);
    await shot('app-filter-390');
    await page.click('[data-show-charts]');
    assert(await page.locator('.plots').evaluate(el=>el.getBoundingClientRect().top>=
      document.querySelector('.app-sidebar').getBoundingClientRect().bottom));
    await page.click('[data-remove-filter=app]');
    await ready();
    assert.equal(await page.inputValue('#by-tenant'),'test');
    assert.equal(await page.innerText('#requestCount'),'3');
    await notes.tap();
    await ready();
    await page.click('[data-clear-filters]');
    await ready();
    assert.equal(await page.inputValue('#period'),'6');
    assert.equal(await page.inputValue('#by-tenant'),'');
    assert.equal(await page.inputValue('#by-app'),'');
    assert.equal(await page.getAttribute('[data-group=app]','aria-pressed'),'true');
    compareApps=false;
    await page.setViewportSize({width:1366,height:840});
    await page.selectOption('#period','24');
    await ready();
    const cache=page.locator('details:has(#cacheBand)');
    await cache.locator('summary').click();
    assert.equal(await page.locator('.cacheApp').count(),2);
    assert.match(await page.locator('.cacheApp').first().innerText(),/TTFT/);
    await page.selectOption('#cacheBand',{index:1});
    await page.setViewportSize({width:390,height:840});
    await cache.evaluate(el=>el.scrollIntoView());
    await shot('cache-band');
    assert.equal(await page.locator('.cacheApp').count(),1);
    assert.match(await cache.innerText(),/app-c/);
    await cache.locator('summary').click();
    await page.setViewportSize({width:1366,height:840});
    for(const lang of ['ru','en']){
      if(lang==='en'){
        await Promise.all([page.waitForEvent('load'),page.selectOption('#language',lang)]);
        await page.click('#theme');
      }
      await page.waitForSelector('.telemetry');
      await page.waitForSelector('#report:not([aria-busy])');
      await page.evaluate(()=>document.fonts.ready);
      await page.selectOption('#chooseMetric','gateway_p95_ms');
      assert.equal(await page.locator('#requestsPlot .bar').count(),27);
      assert.equal(await page.locator('#requestsPlot .chart-marker').count(),2);
      assert.equal(await page.locator('#requestsPlot .chart-marker b').count(),1);
      assert.deepEqual(await page.locator('#cachePlot .chart-scale span').allTextContents(),['0%','25%','50%','75%','100%']);
      for(const chart of ['#cachePlot','#thirdPlot']){
        assert.equal(await page.locator(chart+' .trendFill').count(),0);
        assert.equal(await page.locator(chart+' .trendLine').count(),4);
        const gaps=await page.getAttribute(chart+' .trendGap','d');
        assert.equal(gaps.match(/M/g).length,3);
      }
      assert.equal(await page.locator('#thirdPlot .isolated').count(),1);
      assert.equal(await page.locator('#thirdPlot .trendPoint').count(),27);
      assert.equal(await page.locator('#cachePlot .isolated').count(),1);
      assert.match(await page.locator('.plot:has(#cachePlot) .plotHead span').innerText(),/85/);
      await page.locator('#cachePlot .isolated').evaluate(p=>p.parentNode.focus());
      assert.match(await page.innerText('#cachePlot .ui-chart-tip'),/0\s*%/);
      await page.keyboard.press('ArrowRight');
      assert.equal(await page.locator('#cachePlot g:focus .trendPoint').count(),0);
      await page.keyboard.press('Escape');
      await page.selectOption('#chooseMetric','errors');
      assert.equal(await page.getAttribute('#thirdPlot svg','data-chart'),'bars');
      await page.selectOption('#chooseMetric','ttft_ms');
      await page.waitForSelector('#thirdPlot .chart-empty');
      assert.equal(await page.locator('#thirdPlot .chart-scale span').count(),0);
      assert.match(await page.innerText('#gatewayFirst'),/1[.,]215/);
      assert.match(await page.innerText('#gatewayRate'),/12[.,]45/);
      await page.selectOption('#chooseMetric','gateway_ttft_p95_ms');
      assert.match(await page.innerText('#thirdPlot .ui-chart-caption'),/· 5/);
      for(const field of ['gateway_ttft_p95_ms','gateway_ttft_p50_ms','gateway_ms_per_1k_events']){
        await page.selectOption('#chooseMetric',field);
        assert.equal(await page.locator('#thirdPlot .isolated').count(),1);
        assert.equal(await page.locator('#thirdPlot :is(.trendGap,.trendFill)').count(),0);
        const info=await page.getAttribute('#thirdPlot g[data-info*="#18"]','data-info');
        assert.match(info,/5 \/ 7/);
        if(field==='gateway_ms_per_1k_events')assert.match(info,/12[.,]45.*SSE.*2\D?080/);
      }
      await page.selectOption('#chooseMetric','gateway_p95_ms');
      assert.equal(await page.locator('.telemetry').count(),2);
      assert.equal(await page.locator('#by-node option[value="b-01"]').count(),1);
      const chart=page.locator('.telemetry[data-node="a-01"] .nodeHistory');
      await chart.locator('select').selectOption('error_ratio');
      assert.match(await chart.innerText(),/33[.,]33%/);
      assert(await chart.locator('.mean').count()>0);
      assert(await chart.locator('.mean').count()<3);
      assert.equal(await page.locator('.ui-hours button').count(),168);
      const cell=page.locator('.ui-hours button').first();
      await cell.focus();
      await page.keyboard.press('ArrowDown');
      assert(await page.locator('.ui-hours button').nth(24).evaluate(e=>e===document.activeElement));
      await page.keyboard.press('ArrowRight');
      assert.match(await page.innerText('.ui-heat .ui-chart-tip'),/01:00/);
      await page.keyboard.press('Escape');
      assert.equal(await page.innerText('.ui-heat .ui-chart-tip'),'');
      for(const size of [1366,390,320]){
        await page.setViewportSize({width:size,height:840});
        const explore=page.locator('.analysis');
        const capture=async name=>{
          await explore.evaluate(el=>el.scrollIntoView({block:'center'}));
          assert(await explore.evaluate(el=>el.scrollWidth<=el.clientWidth));
          await shot(lang+'-'+name+'-'+size);
        };
        await page.click('#chartView [value=heat]');
        await capture('heat');
        const extra=page.locator('#extra');
        await extra.evaluate(el=>el.scrollIntoView({block:'center'}));
        await shot(lang+'-metrics-'+size);
        for(const open of [false,true]){
          assert(await extra.evaluate((el,open)=>{
            const report=el.closest('#report'),gap=parseFloat(getComputedStyle(report).rowGap);
            const boxes=[report.querySelector('.analysis'),el.previousElementSibling,el,report.querySelector('.telemetry')]
              .map(section=>section.getBoundingClientRect());
            return el.open===open&&gap>0&&boxes.slice(1).every((box,i)=>Math.abs(box.top-boxes[i].bottom-gap)<1);
          },open),'Audio, detailed metrics and node cards should use the report gap');
          await extra.locator('summary').click();
        }
        await page.click('#chartView [value=models]');
        await page.selectOption('#compareOp','llm.chat');
        await page.selectOption('#compareMetric','generation');
        assert.equal(await explore.locator('progress').count(),2);
        assert.match(await explore.innerText(),/50 (ток|tok)/);
        await capture('models');
        await page.selectOption('#compareOp','audio.diarize');
        assert.equal(await explore.locator('progress').count(),1);
        assert.equal(await page.inputValue('#compareMetric'),'p95_ms');
        await capture('long-model');
        await page.click('#chartView [value=latency]');
        assert.equal(await explore.locator('progress').count(),4);
        assert.match(await explore.innerText(),/180 (мс|ms)/);
        await capture('latency');
      }
      await page.setViewportSize({width:1366,height:840});
      assert.equal(await page.locator('.telemetry[data-node="a-01"] strong').nth(1).innerText(),'4');
      assert.match(await page.innerText('.telemetry[data-node="a-01"]'),/510/);
      assert.equal(await page.locator('.telemetry[data-node="c-01"]').count(),0);
      const metrics=page.locator('.telemetry[data-node="b-01"]');
      await metrics.locator('summary').press('Enter');
      assert.match(await metrics.innerText(),/batch_capacity/);
      await page.evaluate(async()=>await refresh());
      await page.waitForSelector('#report:not([aria-busy])');
      assert.equal(await metrics.locator('details[open]').count(),1);
      assert.equal(await chart.locator('select').inputValue(),'error_ratio');
      assert.equal(await page.locator('#chartView [aria-pressed=true]').getAttribute('value'),'latency');
      stale=true;
      await page.evaluate(async()=>await refresh());
      await page.waitForSelector('#report:not([aria-busy])');
      assert.equal(await page.locator('.telemetry[data-node="a-01"] .stat').count(),0);
      assert.match(await chart.innerText(),/33[.,]33%/);
      stale=false;
      await page.evaluate(async()=>await refresh());
      await page.waitForSelector('.telemetry[data-node="a-01"] .stat');
      const point=page.locator('#requestsPlot g[data-info*="#18"]');
      const tip=page.locator('#requestsPlot .ui-chart-tip');
      assert.equal(await point.locator('title').count(),0);
      for(const width of [1366,1270,1024,390,320]){
        await page.setViewportSize({width,height:840});
        await page.evaluate(()=>new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve))));
        const rows=await page.locator('.split vetka-segments').evaluate(menu=>{
          const buttons=Array.from(menu.querySelectorAll('button'));
          if(menu.scrollWidth>menu.clientWidth+1||buttons.some(b=>b.scrollWidth>b.clientWidth+1))return [];
          return [...new Set(buttons.map(b=>b.offsetTop))].map(top=>buttons.filter(b=>b.offsetTop===top).length);
        });
        assert.deepEqual(rows,width>=1270?[10]:width===1024?[5,5]:[2,2,2,2,2],lang+' comparison at '+width);
        await page.locator('[data-part=summary] .reportStats').evaluate(el=>el.scrollIntoView({block:'start'}));
        const heading=page.locator('.stat:has(#gatewayFirst) .metric-label');
        assert.equal(await heading.innerText(),'ZATO TTFT · p95');
        assert(await heading.evaluate(el=>el.clientHeight<=26&&el.scrollWidth<=el.clientWidth+1),
          lang+' first token heading at '+width);
        await shot(lang+'-summary-'+width);
        if(width===390){
          await heading.tap();
          await page.waitForSelector('#metric-tip-gatewayFirst');
          assert.equal(await page.innerText('#metric-tip-gatewayFirst'),
            lang==='ru'?'ZATO до первого токена':'ZATO to first token');
          await shot(lang+'-metric-tip');
          await page.tap('#gatewayFirst');
          assert(!await page.isVisible('#metric-tip-gatewayFirst'));
        }
        await page.locator('#requestsPlot').evaluate(el=>el.scrollIntoView({block:'center'}));
        await page.mouse.move(1,1);
        await page.evaluate(()=>document.activeElement.blur());
        await page.keyboard.press('Escape');
        await page.evaluate(async()=>{
          await document.fonts.ready;
          await new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve)));
        });
        const initial=await geometry();
        for(const dates of await page.locator('.plot .chart-dates').all()){
          assert(await dates.evaluate(el=>{
            const labels=Array.from(el.children).map(span=>span.getBoundingClientRect()).filter(r=>r.width);
            return labels.length>=2&&labels.every((r,i)=>!i||r.left>=labels[i-1].right);
          }));
        }
        await shot(lang+'-series-'+width);
        await point.hover();
        await tip.waitFor();
        assert.match(await tip.innerText(),/7.*#18/);
        assert(await tip.evaluate(el=>el.getBoundingClientRect().bottom<=el.closest('.plot').getBoundingClientRect().bottom));
        assert.deepEqual(await geometry(),initial);
        await shot(lang+'-hover-'+width);
        await page.locator('#requestsPlot g[data-info*="#42"]').hover();
        assert.match(await tip.innerText(),/long-node-name/);
        assert.deepEqual(await geometry(),initial);
        await page.mouse.move(1,1);
        await tip.waitFor({state:'hidden'});
        await point.focus();
        await page.keyboard.press('ArrowRight');
        await tip.waitFor();
        assert.deepEqual(await geometry(),initial);
        await page.keyboard.press('Escape');
        await tip.waitFor({state:'hidden'});
        await point.tap();
        await tip.waitFor();
        assert.deepEqual(await geometry(),initial);
        await page.locator('.telemetry').first().evaluate(el=>el.scrollIntoView({block:'center'}));
        await shot(lang+'-window-'+width);
      }
      for(const [field,pattern] of [['error_rate',/14[.,]29%/],['service.diarization_ms',/180 (мс|ms)/],
          ['gufo.queue_ms',/0 (мс|ms)/],['gufo.completion_tokens_per_second',/58[.,]5/],['service.audio_seconds',/25 (с|s)/]]){
        await page.selectOption('#chooseMetric',field);
        const label=await page.locator('#thirdPlot g[data-info*="#18"]').getAttribute('aria-label');
        assert.match(label,pattern);
        if(field==='service.diarization_ms')assert.match(label,/2 \/ 7/);
      }
      if(lang==='ru'){
        await page.selectOption('#by-tenant','alice');
        await page.waitForSelector('#report:not([aria-busy])');
        const panel=page.locator('[data-part=insights]');
        await page.locator('.insights > summary').click();
        for(const [i,label] of ['Выросло время внутри ZATO','Дольше ждём узел','Выросла доля запросов',''].entries()){
          scenario=i+1;
          await page.selectOption('#period',i%2?'24':'6');
          await page.waitForSelector('#report:not([aria-busy])');
          const text=await panel.innerText();
          if(label)assert(text.includes(label),text.slice(0,200));
          assert.equal(text.includes('Гипотезы'),!!label);
          assert.equal(await page.inputValue('#by-tenant'),'alice');
          if(i===2){
            const overflow=await panel.evaluate(el=>[el,...el.querySelectorAll('*')]
              .filter(n=>n.clientWidth&&n.scrollWidth>n.clientWidth+1)
              .map(n=>[n.tagName,n.clientWidth,n.scrollWidth,getComputedStyle(n).overflowWrap]));
            assert.deepEqual(overflow,[]);
            await shot('diagnosis-long-input');
          }
        }
        scenario=0;
        await page.selectOption('#by-tenant','');
        await page.waitForSelector('#report:not([aria-busy])');
      }
      await page.selectOption('#by-node','c-01');
      await page.waitForSelector('#report:not([aria-busy])');
      assert.equal(await page.locator('.telemetry').count(),0);
      await page.selectOption('#by-node','');
      await page.waitForSelector('.telemetry');
    }
    const ids=['5f29a88b-f281-43bd-895c-c494511d4801','5f29a88b-f281-43bd-895c-c494511d4802'];
    let stopped='';
    await page.route(admin+'/admin/v1/requests/active',route=>route.fulfill({json:{requests:ids.filter(id=>id!==stopped)
      .map(id=>({id,model:'demo/chat',operation:'llm.chat',app:'sample',tenant:'demo',key_id:'zk_'+id.slice(-1).repeat(32),node:'a-01',ms:4520,stage:'sse'}))}}));
    await page.route(admin+'/admin/v1/requests/*/stop',route=>{
      stopped=route.request().url().split('/').at(-2);
      return route.fulfill({json:{state:'stop_requested',id:stopped,cancel_confirmed:null}});
    });
    await page.setViewportSize({width:1366,height:840});
    await page.click('nav a[href="#requests"]');
    const chosen=page.locator('[data-call="'+ids[1]+'"]');
    assert.match(await chosen.locator('.requestMeta').innerText(),/sample\s*demo\s*·\s*zk_22222…222222/);
    await chosen.locator('[data-ask]').click();
    await chosen.locator('[data-back]').click();
    assert.equal(stopped,'');
    await chosen.locator('[data-ask]').click();
    await chosen.locator('[data-stop]').waitFor();
    await page.setViewportSize({width:390,height:840});
    for(const width of [320,390]){
      await page.setViewportSize({width,height:840});
      assert(await chosen.evaluate(el=>el.firstElementChild.clientWidth>=el.clientWidth-2&&
        el.scrollWidth<=el.clientWidth&&el.querySelector('strong').getClientRects().length===1),
        'Confirmation must not squeeze model names into a column of single letters');
    }
    await chosen.scrollIntoViewIfNeeded();
    await shot('active-confirm');
    await chosen.locator('[data-stop]').click();
    await chosen.waitFor({state:'detached'});
    assert.equal(stopped,ids[1]);
    assert.equal(await page.locator('[data-call]').count(),1);
    await page.unrouteAll({behavior:'wait'});
    assert.deepEqual(errors,[]);
    console.log('PASS',engine,'app selection and reset, RU/EN live and stale telemetry, history, heatmap, model and stage charts, filtering, stable hover, keyboard and touch');
  }finally{await browser.close()}
})().catch(err=>{console.error(err.message.slice(0,550),err.stack.split('\n').filter(l=>l.includes('[eval]')).at(-1));process.exit(1)});
