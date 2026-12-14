// VIvid launcher: fills the design's Home and the other pages from the Rust side (src-tauri/src/main.rs).
(() => {
  const invoke = window.__TAURI__.core.invoke;
  const body = document.body;
  const $ = (id) => document.getElementById(id);
  const REPO = 'https://github.com/Awakelol/VIvid-8GB';
  let checks = [];
  let profile = 'S';
  let running = false;
  let runId = null;
  let initialized = false;
  let playBusy = false;
  let folderBusy = false;
  let gameOk = false;

  const showError = (e) => { const el = $('error'); el.textContent = String(e); el.hidden = !e; };
  const call = async (cmd, args) => { try { showError(''); return await invoke(cmd, args); } catch (e) { showError(e); throw e; } };
  const whileWorking = async (buttons, action, pending = 'Working…') => {
    if (buttons.some((b) => b.disabled)) return;
    const labels = buttons.map((b) => b.querySelector('.play-label') || b);
    const previous = labels.map((label) => label.textContent);
    buttons.forEach((b, i) => {
      b.disabled = true;
      labels[i].textContent = pending;
    });
    try {
      return await action();
    } finally {
      buttons.forEach((b, i) => {
        labels[i].textContent = previous[i];
        b.disabled = false;
      });
    }
  };
  const actionButtons = (action) => [...document.querySelectorAll('[data-act="' + action + '"]')];

  // Pages
  const go = (page) => {
    body.dataset.page = page;
    document.querySelectorAll('.nav-item').forEach((n) => n.classList.toggle('active', n.dataset.go === page));
    if (page === 'settings') loadBeforeGameSettings();
  };
  document.querySelectorAll('[data-go]').forEach((el) => el.addEventListener('click', (e) => { e.preventDefault(); go(el.dataset.go); }));

  // Profile
  const setProfile = (p) => {
    profile = p;
    body.dataset.profile = p;
    document.querySelectorAll('[data-pick]').forEach((x) => x.setAttribute('aria-pressed', String(x.dataset.pick === p)));
    $('step-settings').textContent = 'Settings applied · Series ' + p;
  };
  const profileButtons = [...document.querySelectorAll('[data-pick]')];
  profileButtons.forEach((b) => b.addEventListener('click', async () => {
    if (b.disabled || b.dataset.pick === profile) return;
    settingsBusy = true;
    renderBeforeGameSettings();
    try {
      await call('set_profile', { profile: b.dataset.pick });
      setProfile(b.dataset.pick);
    } catch {
      // The selected profile remains the last one saved.
    } finally {
      settingsBusy = false;
      renderBeforeGameSettings();
    }
  }));

  const settingButtons = [...document.querySelectorAll('[data-setting]')];
  const recommendButton = $('recommend-settings');
  const settingsStatus = $('before-game-status');
  let settings = null;
  let settingsBusy = false;
  const settingValues = (s) => ({
    upscaler: s.upscaler === 'off' ? "Game's own" : s.upscaler.toUpperCase(),
    host_rt: s.host_rt === 'on' ? 'On' : 'Off',
    frame_rate: s.frame_rate + ' FPS',
  });
  const renderBeforeGameSettings = () => {
    const disabled = !initialized || settingsBusy || playBusy || folderBusy || running;
    profileButtons.forEach((b) => { b.disabled = disabled; });
    $('play').disabled = !initialized || playBusy || folderBusy || (settingsBusy && !running);
    $('play2').disabled = $('play').disabled;
    recommendButton.disabled = disabled;
    recommendProfiles.forEach((button) => { button.disabled = disabled; });
    settingButtons.forEach((b) => {
      const unavailable = b.value === 'dlss' && settings?.dlss_available === false;
      b.disabled = disabled || !settings || unavailable;
      b.title = unavailable ? 'NVIDIA cards only' : '';
      b.setAttribute('aria-pressed', String(settings?.[b.dataset.setting] === b.value));
    });
  };
  const editBeforeGameSettings = async (action, pending) => {
    if (settingsBusy || playBusy) return;
    settingsBusy = true;
    settingsStatus.textContent = pending;
    renderBeforeGameSettings();
    try {
      settingsStatus.textContent = await action();
    } catch (e) {
      settingsStatus.textContent = String(e);
    } finally {
      settingsBusy = false;
      renderBeforeGameSettings();
    }
  };
  const loadBeforeGameSettings = () => editBeforeGameSettings(async () => {
    settings = await invoke('before_game_settings');
    return '';
  }, 'Loading settings…');
  settingButtons.forEach((b) => b.addEventListener('click', () => editBeforeGameSettings(async () => {
    const key = b.dataset.setting;
    await invoke('set_before_game_setting', { key, value: b.value });
    settings[key] = b.value;
    if (key === 'frame_generation' || key === 'frame_generator') {
      if (settings.frame_generator === 'xess' && settings.frame_generation !== 'off') {
        await startXess();
      } else {
        await invoke('xess_skip');
        await refreshXess(++xessRequest);
      }
    }
    return 'Saved for the next start.';
  }, 'Saving…')));
  const recommendChoice = $('recommend-profile-choice');
  const recommendProfiles = [...document.querySelectorAll('[data-recommend-profile]')];
  const recommend = (profile = null) => editBeforeGameSettings(async () => {
    const result = await invoke('use_recommended_settings', { profile });
    recommendChoice.hidden = result !== null;
    if (result === null) return '';
    const [recommendedProfile, saved] = result;
    settings = saved;
    setProfile(recommendedProfile);
    const values = settingValues(saved);
    return 'Saved Series ' + recommendedProfile + ' with ' + values.upscaler +
      ', ray tracing ' + values.host_rt + ' and frame-rate cap ' + values.frame_rate + '.';
  }, 'Finding recommended settings...');
  recommendButton.addEventListener('click', () => recommend());
  recommendProfiles.forEach((button) => {
    button.addEventListener('click', () => recommend(button.dataset.recommendProfile));
  });

  // Checks
  const tile = (c) => {
    const d = document.createElement('div');
    d.className = 'check ' + (c.ok ? 'ok' : 'warn');
    d.innerHTML = '<span class="sq"></span><div><span class="label"></span><b></b><span class="muted small"></span></div>';
    d.querySelector('.label').textContent = c.label;
    d.querySelector('b').textContent = c.value;
    d.querySelector('.muted').textContent = c.detail;
    d.querySelector('.muted').title = c.detail;
    if (!c.ok && c.fix) {
      const b = document.createElement('button');
      b.type = 'button'; b.className = 'btn-fix'; b.textContent = c.fix === 'pick' ? 'PICK' : 'FIX';
      if (c.fix === 'pick') {
        b.dataset.act = 'pick';
        b.addEventListener('click', () => pickFolder());
      } else {
        b.addEventListener('click', () => whileWorking([b], () => call('fix', { id: c.id }).catch(() => {})));
      }
      d.appendChild(b);
    }
    return d;
  };
  const folderButtons = () => actionButtons('pick').forEach((button) => {
    button.disabled = running;
  });
  const fill = (id, list) => { const el = $(id); el.replaceChildren(...list.map(tile)); };
  const refreshChecks = async () => {
    try { checks = await invoke('checks'); } catch (e) { showError(e); return; }
    const by = (id) => checks.find((c) => c.id === id);
    const home = ['game', 'shaders', 'gpu', 'pagefile'].map(by).filter(Boolean);
    fill('home-checks', home);
    $('ok-count').textContent = home.filter((c) => c.ok).length + ' of ' + home.length + ' OK';
    fill('all-checks', checks);
    fill('crash-checks', ['pagefile', 'gpu', 'overlays', 'ram'].map(by).filter(Boolean));
    folderButtons();
    const warns = checks.filter((c) => !c.ok).length;
    $('warn-badge').hidden = warns === 0; $('warn-badge').textContent = warns;
    $('pc-summary').textContent = (checks.length - warns) + ' of ' + checks.length + ' OK';
    const t = new Date();
    $('ready-detail').textContent = 'last check ' + String(t.getHours()).padStart(2, '0') + ':' + String(t.getMinutes()).padStart(2, '0');
    const game = by('game');
    if (game) {
      gameOk = game.ok;
      $('folder-value').textContent = game.value; $('folder-detail').textContent = game.detail;
      $('folder-tile').className = 'check ' + (game.ok ? 'ok' : 'warn');
    }
  };
  let checksPending = null;
  const loadChecks = () => {
    if (!checksPending) {
      checksPending = whileWorking(actionButtons('recheck'), refreshChecks, 'Checking…')
        .finally(() => { checksPending = null; });
    }
    return checksPending;
  };
  const pickFolder = async (fromPlay = false) => {
    if (!initialized || folderBusy || running || settingsBusy) return;
    folderBusy = true;
    renderBeforeGameSettings();
    try {
      await whileWorking(actionButtons('pick'), async () => {
        const dir = await call('pick_game_folder').catch(() => null);
        if (!dir) return;
        gameOk = true;
        await checksPending;
        await loadChecks();
        if (fromPlay) go('home');
      });
    } finally {
      folderBusy = false;
      renderBeforeGameSettings();
    }
  };

  // Last session
  const showSession = (s) => {
    $('session').hidden = !s; $('no-session').hidden = !!s;
    if (!s) return;
    $('s-fps').textContent = s.fps.toFixed(1);
    $('s-low').textContent = s.low1.toFixed(1);
    const m = Math.round(s.played_minutes);
    $('s-played').textContent = m >= 60 ? Math.floor(m / 60) + ' h ' + (m % 60) + ' m' : m + ' m';
    $('s-profile').textContent = s.profile || '-';
    $('s-crashes').textContent = s.device_lost ? 'Yes' : 'No';
    const bars = $('bars'); bars.replaceChildren();
    s.bars.forEach((v) => {
      const bar = document.createElement('div');
      bar.className = 'bar';
      bar.style.height = Math.min(100, v) + '%';
      [[0, 16.7, 's1'], [16.7, 33.3, 's2'], [33.3, 80, 's3'], [80, 100000, 's4']].forEach(([lo, hi, c]) => {
        const part = Math.max(0, Math.min(v, hi) - lo) / v * 100;
        if (part > 0) { const sp = document.createElement('span'); sp.className = c; sp.style.height = part + '%'; bar.appendChild(sp); }
      });
      bars.appendChild(bar);
    });
    const axis = $('axis').children;
    axis[1].textContent = Math.round(m / 3) + ' min'; axis[2].textContent = Math.round(2 * m / 3) + ' min';
  };

  // Starting
  const cells = $('cells');
  for (let i = 0; i < 48; i++) cells.appendChild(document.createElement('span'));
  let tipTurn = 0;
  const showProgress = (p) => {
    const compiling = p.of > 0;
    $('pipeline-progress').hidden = !compiling;
    $('pipeline-tip').hidden = !compiling && !p.xess_fallback;
    const share = compiling ? p.made / p.of : 0;
    $('p-made').textContent = p.made; $('p-of').textContent = '/ ' + p.of;
    [...cells.children].forEach((c, i) => c.classList.toggle('on', i < Math.round(share * 48)));
    $('p-share').textContent = Math.round(share * 100) + '% · this only happens when shaders change';
    $('starting-detail').textContent = p.of > 0 ? p.made + '/' + p.of : '';
    $('step-compile').textContent = 'Compiling pipelines' + (p.of > 0 ? ' · ' + p.made + ' / ' + p.of : '');
    $('step-compile').className = compiling ? 'now' : 'todo';
    $('step-start').className = p.of > 0 ? 'todo' : 'now';
    tipTurn++;
    if (p.xess_fallback) {
      $('p-tip').textContent = "Intel XeSS frame generation not downloaded: this run uses the game's own frame generation.";
      return;
    }
    $('p-tip').textContent = p.minutes_left != null && Math.floor(tipTurn / 6) % 2 === 1
      ? 'Loading pipelines for the first time. This will take ~' + p.minutes_left + ' mins, please let it finish.'
      : 'First time compiling pipelines - you might encounter crashes at first launch.';
  };

  // Play / Stop
  const setRunning = (phase) => {
    const wasRunning = running;
    running = phase === 'starting' || phase === 'running';
    folderButtons();
    renderBeforeGameSettings();
    if (wasRunning && !running && body.dataset.page === 'settings') loadBeforeGameSettings();
    body.dataset.running = String(phase === 'running');
    if (!playBusy) document.querySelector('.play-label').textContent = running ? 'STOP' : 'PLAY';
    $('ready-word').textContent = phase === 'running' ? 'RUNNING' : 'READY';
    $('ready-detail').hidden = running;
  };
  const play = async () => {
    if ($('play').disabled) return;
    if (!running && !gameOk) {
      await pickFolder(true);
      return;
    }
    playBusy = true;
    renderBeforeGameSettings();
    document.querySelector('.play-label').textContent = running ? 'Stopping?' : 'Starting?';
    try {
      if (running) await call('stop', { runId });
      else {
        await call('play');
        clearTimeout(xessTimer);
        await refreshXess(++xessRequest).catch(() => {});
      }
    } catch {
      // The command error is shown above the current page.
    } finally {
      await tick();
      playBusy = false;
      setRunning(currentPhase);
    }
  };
  $('play').addEventListener('click', play);
  $('play2').addEventListener('click', play);

  let timer = null;
  let pollId = 0;
  let pollError = '';
  let currentPhase = 'ready';
  let lastSession = null;
  const tick = async () => {
    const id = ++pollId;
    clearTimeout(timer);
    let p = null;
    try {
      p = await invoke('poll');
    } catch (e) {
      if (id === pollId && String(e) !== pollError && $('error').hidden) {
        pollError = String(e);
        showError(e);
      }
    }
    if (id !== pollId) return;
    if (p) {
      if (pollError && $('error').textContent === pollError) showError('');
      pollError = '';
      const previousPhase = currentPhase;
      currentPhase = p.phase;
      runId = p.run_id;
      body.dataset.phase = p.phase === 'running' ? 'ready' : p.phase;
      setRunning(p.phase);
      if (running || !settingsBusy) setProfile(p.profile);
      if (p.phase === 'starting') showProgress(p);
      if (p.phase === 'crashed') {
        if (previousPhase !== 'crashed') go('home');
        $('crash-title').textContent = p.startup_error
          ? '[ COULD NOT START THE GAME ]' : '[ THE GAME STOPPED UNEXPECTEDLY ]';
        $('crashed-detail').textContent = p.startup_error ? 'at startup' : 'after ' + p.ran_minutes + ' min';
        $('crash-text').textContent = p.startup_error || ('It closed after ' + p.ran_minutes + ' minutes on the Series ' +
          p.crash_profile + ' profile. Report a problem to bundle the logs and settings and open the GitHub issue form.');
      }
      if (!running) {
        const session = JSON.stringify(p.session);
        if (session !== lastSession) {
          showSession(p.session);
          lastSession = session;
        }
      }
    }
    timer = setTimeout(tick, running ? 1000 : 5000);
  };

  // Actions
  document.querySelectorAll('[data-act]').forEach((b) => b.addEventListener('click', async () => {
    const act = b.dataset.act;
    if (act === 'logs') await whileWorking(actionButtons('logs'), () => call('open_logs').catch(() => {}));
    if (act === 'pick') pickFolder();
    if (act === 'recheck') loadChecks();
    if (act === 'update-check') checkUpdate();
    if (act === 'report') await whileWorking(actionButtons('report'), async () => {
      const results = document.querySelectorAll('[data-report-result]');
      results.forEach((el) => { el.textContent = 'Bundling logs…'; });
      try {
        const [zip, opened] = await call('report_problem');
        const message = opened ? 'Attach this archive to the issue. ' : 'Could not open the issue form. Archive saved to ';
        results.forEach((el) => { el.textContent = message + zip; });
      } catch {
        results.forEach((el) => { el.textContent = $('error').textContent; });
      }
    });
  }));
  const openLink = (button, url) => whileWorking([button], () => call('open_url', { url }).catch(() => {}));
  document.querySelectorAll('[data-url]').forEach((b) => b.addEventListener('click', () => openLink(b, REPO + b.dataset.url)));

  // Updates
  const showPackageNotes = (notes) => {
    const box = $('package-notes');
    const button = $('show-notes');
    const lines = notes?.trimEnd().split(/\r?\n/) || [];
    box.textContent = lines.slice(0, 40).join('\n') || 'No notes in this package.';
    button.hidden = lines.length <= 40;
    button.onclick = () => {
      box.textContent = notes;
      button.hidden = true;
    };
  };
  const renderReleaseNotes = (notes) => {
    const box = $('upd-notes');
    box.replaceChildren();
    box.scrollTop = 0;
    let list;
    for (const line of notes.split(/\r?\n/)) {
      const bullet = line.startsWith('- ');
      const node = document.createElement(bullet ? 'li' : 'div');
      if (bullet) {
        if (!list) list = box.appendChild(document.createElement('ul'));
        list.append(node);
      } else {
        list = null;
        box.append(node);
        if (/^#{1,2} /.test(line)) node.className = 'label';
      }
      const content = line.replace(/^(?:#{1,2}|-) /, '');
      if (!content) node.append(document.createElement('br'));
      content.split(/\*\*([^*]+)\*\*/).forEach((part, i) => {
        if (i % 2) node.appendChild(document.createElement('strong')).textContent = part;
        else node.append(part);
      });
    }
  };
  const missingNotes = 'Release notes could not be loaded. Open on GitHub.';
  let release = null;
  const checkUpdate = () => whileWorking(actionButtons('update-check'), async () => {
    const status = $('upd-status');
    status.textContent = 'Checking…';
    status.title = '';
    try {
      release = await invoke('check_update');
    } catch (e) {
      release = null;
      $('upd-latest').textContent = 'Unavailable';
      renderReleaseNotes(missingNotes);
      $('update-banner').hidden = true;
      $('new-tag').hidden = true;
      status.textContent = 'Could not check for updates. Try again later.';
      status.title = String(e);
      return;
    }
    $('upd-current').textContent = release.current;
    status.textContent = release.newer ? 'VIvid ' + release.latest + ' is ready.' : 'You are up to date.';
    $('upd-latest').textContent = [release.latest, release.published_at?.slice(0, 10)].filter(Boolean).join(' / ');
    $('upd-latest').title = release.name || '';
    renderReleaseNotes(release.notes === null ? missingNotes : release.notes || 'No release notes.');
    $('update-banner').hidden = !release.newer; $('update-text').textContent = 'VIvid ' + release.latest + ' is ready';
    $('new-tag').hidden = !release.newer;
  }, 'Checking…');
  $('upd-open').addEventListener('click', () => openLink($('upd-open'), release?.url || REPO + '/releases'));

  // XeSS download
  const xessBanner = $('xess-banner');
  const xessMessage = $('xess-message');
  const xessAction = $('xess-action');
  let xessTimer = null;
  let xessRequest = 0;

  const refreshXess = async (request) => {
    const state = await invoke('xess_status');
    if (request !== xessRequest) return;
    xessBanner.hidden = state.phase === 'hidden';
    if (state.phase === 'failed') {
      xessMessage.textContent = state.message;
      xessAction.textContent = 'Retry';
    } else if (state.phase === 'downloading') {
      const mb = (bytes) => Math.round(bytes / 1_000_000);
      const size = state.total ? ' ' + mb(state.done) + ' / ' + mb(state.total) + ' MB' :
        state.done ? ' ' + mb(state.done) + ' MB' : '?';
      xessMessage.textContent = 'Intel XeSS frame generation: downloading' + size;
      xessAction.textContent = 'Skip';
      xessTimer = setTimeout(() => refreshXess(request).catch(() => {}), 500);
    }
  };

  const startXess = async () => {
    const request = ++xessRequest;
    clearTimeout(xessTimer);
    try {
      await invoke('xess_start');
      await refreshXess(request);
    } catch {
      if (request !== xessRequest) return;
      xessBanner.hidden = false;
      xessMessage.textContent = 'Could not prepare the XeSS download.';
      xessAction.textContent = 'Retry';
    }
  };

  xessAction.addEventListener('click', async () => {
    if (xessAction.disabled) return;
    const retry = xessAction.textContent === 'Retry';
    xessAction.disabled = true;
    try {
      if (retry) {
        await startXess();
      } else {
        const request = ++xessRequest;
        clearTimeout(xessTimer);
        await invoke('xess_skip');
        await refreshXess(request);
      }
    } catch (e) {
      showError(e);
    } finally {
      xessAction.disabled = false;
    }
  });

  // Start
  checkUpdate();
  (async () => {
    await startXess();
    const b = await call('bootstrap').catch(() => null);
    if (b) {
      setProfile(b.profile);
      gameOk = b.game_ok;
      $('side-version').textContent = 'v' + b.version + ' · GPL-3.0';
      $('about-version').textContent = b.version;
      $('upd-current').textContent = b.version;
      showPackageNotes(b.notes);

    }
    if (b) {
      initialized = true;
      await tick();
      if (!gameOk && currentPhase === 'ready') go('settings');
      renderBeforeGameSettings();
    }
    loadChecks();
  })();
})();
