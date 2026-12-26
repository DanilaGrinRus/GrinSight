(() => {
  const guide = document.querySelector('.pool-guide');
  if (!guide) return;
  const ru = document.documentElement.lang === 'ru';
  const picker = guide.querySelector('select');
  const destinations = {eu:'grin.2miners.com', us:'us-grin.2miners.com', asia:'asia-grin.2miners.com'};
  const result = guide.querySelector('[role=status]');
  function update() {
    const server = destinations[picker.value] + ':3030';
    guide.querySelector('[data-host]').textContent = destinations[picker.value];
    guide.querySelector('[data-url]').textContent = 'stratum+tcp://' + server;
    guide.querySelector('[data-command]').textContent = 'lolMiner.exe --coin GRIN-C32 --pool ' + server + ' --user YOUR_ADDRESS.rig01';
    result.textContent = '';
  }
  for (const button of guide.querySelectorAll('button[data-copy]')) {
    button.hidden = false;
    button.addEventListener('click', async () => {
      const code = button.closest('.pool-data').querySelector('code');
      const value = code.textContent;
      try {
        await navigator.clipboard.writeText(value);
        if (value !== code.textContent) return;
        result.textContent = button.dataset.copy === 'url'
          ? (ru ? 'URL пула скопирован' : 'Pool URL copied')
          : (ru ? 'Шаблон скопирован. Замените YOUR_ADDRESS перед запуском.' : 'Template copied. Replace YOUR_ADDRESS before running.');
      } catch {
        const range = document.createRange();
        range.selectNodeContents(code);
        const selection = window.getSelection();
        selection.removeAllRanges();
        selection.addRange(range);
        result.textContent = ru ? 'Текст выделен. Скопируйте его вручную.' : 'Text selected. Copy it manually.';
      }
    });
  }
  picker.disabled = false;
  picker.addEventListener('change', update);
  window.addEventListener('pageshow', update);
  update();
})();
