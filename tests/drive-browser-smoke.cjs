/* Isolated Chrome regression: Drive iframe, original filename, swallowed player clicks, and retry. */
const assert = require('node:assert/strict');
const path = require('node:path');
const puppeteer = require('puppeteer');

(async () => {
  const browser = await puppeteer.launch({ headless: true, enableExtensions: true });
  try {
    const id = await browser.installExtension(path.resolve(__dirname, '../browser-extension'));
    const target = await browser.waitForTarget(t => t.type() === 'service_worker' && t.url().includes(id));
    const worker = await target.worker();
    const file = 'https://drive.google.com/file/d/browser-test-file/view?resourcekey=test';
    await worker.evaluate(file => {
      globalThis.testRequests = [];
      globalThis.testReject = false;
      OpenIDMNative.request = async message => {
        testRequests.push(message);
        if (testReject) throw new Error('Uji: desktop belum tersedia');
        return message.type === 'info' ? { ok: true, info: { url: file, title: 'movie.mp4', filename: 'movie.mp4', category: 'Video', direct: true,
          formats: [{ format_id: 'direct', resolution: 'Original', quality: 'Berkas asli Google Drive', ext: 'mp4' }] } } : { ok: true, task_id: 'test-drive' };
      };
    }, file);
    const page = await browser.newPage();
    page.setDefaultTimeout(15000);
    await page.setViewport({ width: 1100, height: 750 });
    await page.setRequestInterception(true);
    page.on('request', request => {
      const top = request.url().startsWith('https://drive.google.com/file/');
      const html = top ? '<html><head><title>movie.mp4 - Google Drive</title></head><body><iframe style="width:900px;height:550px;border:0" src="https://docs.google.com/player?internal=1"></iframe><div style="position:absolute;inset:0;width:900px;height:550px;z-index:100;background:#222"></div></body></html>' :
        '<html><body style="margin:0"><div id="player" style="position:relative;width:850px;height:0;overflow:visible"><video style="position:absolute;width:850px;height:500px"></video></div><script>document.querySelector("#player").addEventListener("click", e => {e.stopImmediatePropagation()}, true)</script></body></html>';
      request.respond({ status: 200, contentType: 'text/html', body: html }).catch(() => {});
    });
    await page.goto(file);
    const frame = await page.waitForFrame(f => f.url().startsWith('https://docs.google.com/player'));
    await page.waitForSelector('.openidm-floating-panel .openidm-btn-pill');
    assert.equal(await frame.$eval('.openidm-floating-panel', el => el.parentElement.tagName), 'BODY');
    await page.click('.openidm-floating-panel .openidm-btn-pill');
    await page.waitForSelector('.openidm-dropdown.open .openidm-dropdown-item');
    await page.click('.openidm-dropdown-item');
    await page.waitForFunction(() => document.querySelector('#openidm-toast')?.textContent.includes('antrean'));
    const requests = await worker.evaluate(() => testRequests);
    assert.equal(requests[0].type, 'info');
    assert.equal(requests[0].url, file);
    assert.equal(requests[1].type, 'add');
    assert.equal(requests[1].url, file);
    assert.equal(requests[1].format_id, 'direct');
    assert.equal(requests[1].filename, 'movie.mp4');
    console.log('PASS: Drive button stays above the poster overlay and queues the original file without renaming');

    await page.evaluate(() => {
      document.querySelector('.openidm-close-btn').click();
      document.querySelector('iframe').nextElementSibling.remove();
    });
    await frame.click('.openidm-btn-pill');
    await frame.waitForSelector('.openidm-dropdown.open .openidm-dropdown-item');
    await frame.click('.openidm-dropdown-item');
    await frame.waitForFunction(() => document.querySelector('#openidm-toast')?.textContent.includes('antrean'));
    const iframeRequests = await worker.evaluate(() => testRequests.slice(2));
    assert.equal(iframeRequests[0].url, file);
    assert.equal(iframeRequests[1].url, file);
    console.log('PASS: iframe button works with a zero-height parent and a player that consumes clicks');

    await page.reload();
    await worker.evaluate(() => { testReject = true; });
    await page.waitForSelector('.openidm-floating-panel .openidm-btn-pill');
    await page.click('.openidm-floating-panel .openidm-btn-pill');
    await page.waitForSelector('.openidm-retry-btn');
    assert.match(await page.$eval('.openidm-dropdown-list', el => el.textContent), /desktop belum tersedia/);
    await page.click('.openidm-retry-btn');
    await page.waitForSelector('.openidm-retry-btn');
    console.log('PASS: desktop error stays visible and retry remains clickable');
  } finally { await browser.close(); }
})().catch(error => { console.error(error); process.exitCode = 1; });
