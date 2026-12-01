// NIX Deck's game window: logs the account in and enters its character. Injected before the game's
// own scripts (main frame only). The deck fills in LOGIN below; nothing asks the player to type it.
(function () {
  if (window.top !== window || window.__nixDeckSession) return;
  const LOGIN = /*NIXDECK_LOGIN*/null;
  // Catch the game's simulation worker. OpenSRO's createSimulationHost (engine/runtime/simulation/host.ts)
  // creates it with { name: "sro-simulation" }; its WorkerMessage { kind: "session", state } carries the
  // session state to the page (engine/contracts/simulation.ts).
  const NativeWorker = window.Worker;
  if (typeof NativeWorker !== 'function') return;
  const post = NativeWorker.prototype.postMessage;
  let sim = null, state = null, playerLogout = false, attachedAt = 0;
  class Worker extends NativeWorker {
    constructor(url, options) {
      super(...arguments);
      try {
        if (!sim && options && options.name === 'sro-simulation') {
          sim = this;
          attachedAt = Date.now();
          NativeWorker.prototype.addEventListener.call(this, 'message', (event) => {
            try {
              const d = event && event.data;
              if (d && d.kind === 'session' && d.state && typeof d.state === 'object') state = d.state;
            } catch (err) {}
          });
        }
      } catch (err) {}
    }
    postMessage(msg, transfer) {
      if (this === sim) {
        try {
          const k = msg && msg.kind === 'session' && msg.command && msg.command.kind;
          if (k === 'logout' || k === 'exit') playerLogout = true;
          else if (k === 'login' || k === 'enter-world') playerLogout = false;
        } catch (err) {}
      }
      return super.postMessage(...arguments);
    }
  }
  window.Worker = Worker;
  const send = (command) => { if (sim) post.call(sim, { kind: 'session', command }); };
  const apiBase = () => location.origin + '/api';
  window.__nixDeckSession = { send, phase: () => state && state.phase };

  // A small line at the top while the deck logs in; gone once in the world.
  let badge = null;
  const say = (text) => {
    if (!document.body) return;
    if (!badge) {
      badge = document.createElement('div');
      badge.style.cssText = 'position:fixed;top:6px;left:50%;transform:translateX(-50%);z-index:2147483647;' +
        'background:rgba(20,22,28,.85);color:#e8e8e8;font:12px system-ui,sans-serif;padding:4px 10px;border-radius:4px;pointer-events:none';
      document.body.appendChild(badge);
    }
    badge.textContent = 'NIX Deck · ' + text;
    badge.hidden = !text;
  };

  // Login: one step every 2 s. The deck cleared the game's login cookie before opening this
  // window, so there is no session to restore on the first page; after a reload (below) the
  // login just made is restored by the game itself, so that gets its 15 s first.
  const RESTORE_GRACE = 15000, LOGIN_SPACING = 30000, ENTER_SPACING = 15000, SERVERS_SPACING = 10000;
  const MAX_LOGINS = 3, MAX_ENTERS = 3, REFUSED_TITLES = [2, 3];
  const reloaded = (() => { try { return !!sessionStorage.getItem('nixdeck-reloads'); } catch (e) { return false; } })();
  let logins = 0, enters = 0, nextLogin = 0, nextEnter = 0, nextServers = 0, sentLogin = false, stopped = '';

  const pickServer = (servers) => {
    if (LOGIN.server) return servers.find(v => String(v.name).toLowerCase() === LOGIN.server.toLowerCase() || v.id === LOGIN.server);
    return servers.find(v => v.operating && !v.isTest) || servers.find(v => v.operating);
  };

  function step() {
    const now = Date.now();
    if (!sim || !state) { say('Waiting for the game'); return; }
    const s = state;
    if (LOGIN.dry) { say(s.phase === 'world' ? '' : 'test run, no login · ' + s.phase); return; }
    if (s.phase === 'world') { logins = enters = 0; sentLogin = false; say(''); watchLoad(now); return; }
    if (stopped) { say(stopped); return; }
    if (playerLogout) { say('Logged out by hand; automatic login paused'); return; }
    if (s.phase === 'signed-out' || s.phase === 'failed') {
      if (s.phase === 'failed' && sentLogin && (REFUSED_TITLES.includes(s.nativeTitleStatus) || s.code === 'INVALID_CREDENTIALS')) {
        stopped = 'Login refused' + (s.error ? ': ' + String(s.error).replace(/\.$/, '') : '') + '. Check the saved login.';
        return;
      }
      if (reloaded && logins === 0 && now - attachedAt < RESTORE_GRACE) { say('Waiting for the game to restore its login'); return; }
      if (logins >= MAX_LOGINS) { stopped = 'Login failed ' + MAX_LOGINS + ' times' + (s.error ? ' (' + s.error + ')' : '') + '.'; return; }
      if (now < nextLogin) { say('Retrying login' + (s.error ? ' (' + s.error + ')' : '')); return; }
      const servers = s.servers || [];
      const server = pickServer(servers);
      if (!server) {
        if (servers.length && LOGIN.server) { stopped = 'Server "' + LOGIN.server + '" is not in the list.'; return; }
        say('Loading servers…');
        if (now >= nextServers) { nextServers = now + SERVERS_SPACING; send({ kind: 'servers', apiBase: apiBase() }); }
        return;
      }
      logins++; sentLogin = true; nextLogin = now + LOGIN_SPACING;
      say('Logging in to ' + server.name + '…');
      send({ kind: 'login', apiBase: apiBase(), id: LOGIN.id, password: LOGIN.password, serverId: server.id });
      return;
    }
    if (s.phase === 'character-select') {
      const names = (s.characters || []).map(c => c.name);
      if (!names.length) { say('Loading characters…'); return; }
      let name;
      if (LOGIN.character) {
        name = names.find(n => n.toLowerCase() === LOGIN.character.toLowerCase());
        if (!name) { stopped = 'Character "' + LOGIN.character + '" is not on this account.'; return; }
      } else if (names.length === 1) name = names[0];
      else { stopped = 'Several characters: choose one in the account\'s settings.'; return; }
      if (enters >= MAX_ENTERS) { stopped = 'Could not enter ' + name + (s.error ? ' (' + s.error + ')' : '') + '.'; return; }
      if (now < nextEnter) { say('Entering ' + name + '…'); return; }
      enters++; nextEnter = now + ENTER_SPACING;
      say('Entering ' + name + '…');
      send({ kind: 'enter-world', character: name });
      return;
    }
    say({ authenticating: 'Logging in…', 'loading-roster': 'Loading characters…', 'listing-servers': 'Loading servers…',
      connecting: 'Entering the world…', 'entering-world': 'Entering the world…', disconnected: 'Disconnected; the game is reconnecting',
      reconnecting: 'Disconnected; the game is reconnecting' }[s.phase] || s.phase || '');
  }

  // A stalled world load: a world load whose progress has not moved for 45 s is reloaded (the game then
  // restores the session), at most twice in 10 minutes.
  const STALL = 45000, RELOAD_WINDOW = 600000, MAX_RELOADS = 2;
  let lastProgress = '', changedAt = 0;
  function watchLoad(now) {
    const el = document.getElementById('startup-loading');
    if (!el || el.dataset.active !== 'true') { lastProgress = ''; return; }
    const progress = el.style.getPropertyValue('--loading-progress') || '?';
    if (progress !== lastProgress) { lastProgress = progress; changedAt = now; return; }
    if (now - changedAt < STALL) return;
    let reloads = [];
    try { reloads = JSON.parse(sessionStorage.getItem('nixdeck-reloads') || '[]').filter(t => now - t < RELOAD_WINDOW); } catch (e) {}
    if (reloads.length >= MAX_RELOADS) return;
    reloads.push(now);
    try { sessionStorage.setItem('nixdeck-reloads', JSON.stringify(reloads)); } catch (e) {}
    location.reload();
  }

  setInterval(() => { try { step(); } catch (e) {} }, 2000);
})();
