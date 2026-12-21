/* Page UI delegates every network request to the extension worker. */
(function () {
  "use strict";
  if (!document.body || location.origin === "http://127.0.0.1:6899") return;
  const cache = new Map();
  const panels = new Map();
  const sizes = new ResizeObserver(schedulePosition);
  let lastUrl = location.href;
  function send(message) {
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error("OpenIDM tidak merespons. Coba lagi atau buka OpenIDM Desktop.")), 145000);
      chrome.runtime.sendMessage(message, response => {
        clearTimeout(timer);
        const error = chrome.runtime.lastError;
        if (error) reject(new Error("Ekstensi diperbarui. Muat ulang halaman ini."));
        else if (!response || response.error || response.success === false) reject(new Error(response?.error || "Ekstensi tidak merespons."));
        else resolve(response);
      });
    });
  }
  function toast(message, type = "success") {
    let element = document.getElementById("openidm-toast");
    if (!element) {
      element = document.createElement("div");
      element.id = "openidm-toast";
      element.setAttribute("role", "status");
      document.body.append(element);
    }
    element.className = `openidm-toast openidm-toast-${type} show`;
    element.textContent = message;
    clearTimeout(element.hideTimer);
    element.hideTimer = setTimeout(() => element.classList.remove("show"), 5000);
  }
  function bytes(value) {
    if (!(value > 0)) return "";
    const i = Math.min(4, Math.floor(Math.log(value) / Math.log(1024)));
    return `${(value / 1024 ** i).toFixed(1)} ${["B", "KB", "MB", "GB", "TB"][i]}`;
  }
  function playerUrl(player) {
    if (OpenIDM.driveFileUrl(location.href)) return location.href;
    if (player.tagName === "IFRAME") {
      const src = player.getAttribute("data-litespeed-src") || player.getAttribute("src") || player.getAttribute("data-src") || "";
      const yt = src.match(/(?:youtube\.com\/(?:embed\/|v\/|shorts\/)|youtube-nocookie\.com\/embed\/|youtu\.be\/)([a-zA-Z0-9_-]{11})/i);
      if (yt) return `https://www.youtube.com/watch?v=${yt[1]}`;
      const dm = src.match(/(?:dailymotion\.com\/(?:embed\/)?video\/|geo\.dailymotion\.com\/player\/[^\s"'<>]+\?video=)([a-zA-Z0-9]+)/i);
      if (dm) return `https://www.dailymotion.com/video/${dm[1]}`;
      const ok = src.match(/(?:ok\.ru|odnoklassniki\.ru)\/videoembed\/(\d+)/i);
      if (ok) return `https://ok.ru/video/${ok[1]}`;
      try { return new URL(src, location.href).href; } catch { return location.href; }
    }
    return location.href;
  }
  async function loadFormats(container, player) {
    const url = playerUrl(player);
    const source = player.currentSrc || player.src || "";
    const cacheKey = `${url}|${source}`;
    container.textContent = "Menganalisis video di OpenIDM Desktop…";
    let analysisError = "";
    try {
      let info = cache.get(cacheKey);
      if (!info) {
        const response = await send({ action: "FETCH_INFO", url });
        info = response.info;
        if (info?.formats?.length && !OpenIDM.driveFileUrl(info.url)) {
          if (cache.size >= 20) cache.delete(cache.keys().next().value);
          cache.set(cacheKey, info);
        }
      }
      if (playerUrl(player) !== url || (player.currentSrc || player.src || "") !== source) return;
      if (info?.formats?.length) { render(container, info); return; }
    } catch (error) { analysisError = error.message; }
    try {
      const { media } = await send({ action: "GET_TAB_MEDIA" });
      // Never use another player's stream as an implicit fallback.
      const direct = /^https?:\/\//i.test(source) && player.tagName !== "IFRAME" ? source : null;
      const candidates = media.filter(item => item.mediaType !== "audio");
      const candidate = direct ? { url: direct } : candidates.length === 1 ? candidates[0] : null;
      if (candidate) {
        const platform = OpenIDM.corePage(url);
        render(container, { url: platform ? url : candidate.url, title: document.title, formats: [{ format_id: platform ? "best" : "direct", resolution: "Original", quality: platform ? "Unduh lengkap lewat desktop" : "Unduh media terdeteksi", filesize: candidate.filesize, contentType: candidate.contentType, direct: !platform }] });
        return;
      }
    } catch { /* Show actionable recovery below. */ }
    container.textContent = analysisError || "Video belum terdeteksi. Putar video lalu coba analisis lagi.";
    const retry = document.createElement("button");
    retry.className = "openidm-retry-btn";
    retry.textContent = "Coba lagi";
    retry.addEventListener("click", () => loadFormats(container, player));
    container.append(retry);
  }
  function formatClock(totalSeconds) {
    const s = Math.max(0, Math.floor(Number(totalSeconds) || 0));
    const h = Math.floor(s / 3600);
    const m = Math.floor((s % 3600) / 60);
    const sec = s % 60;
    const pad = n => String(n).padStart(2, "0");
    return h > 0 ? `${h}:${pad(m)}:${pad(sec)}` : `${pad(m)}:${pad(sec)}`;
  }
  function render(container, info) {
    const dropdown = container.closest(".openidm-dropdown");
    const clipBar = dropdown?.querySelector(".openidm-clip-bar");
    if (clipBar) clipBar.hidden = Boolean(info.direct);
    container.replaceChildren();
    for (const format of info.formats || []) {
      const item = document.createElement("button");
      item.className = "openidm-dropdown-item";
      const left = document.createElement("span");
      left.className = "openidm-item-left";
      const badge = document.createElement("span");
      badge.className = "openidm-badge-res";
      badge.textContent = format.resolution || "Original";
      const label = document.createElement("span");
      label.className = "openidm-item-label";
      label.textContent = format.quality || format.ext || "Video";
      const size = document.createElement("span");
      size.className = "openidm-item-size";
      size.textContent = format.filesize_formatted || bytes(format.filesize);
      left.append(badge, label);
      item.append(left, size);
      item.addEventListener("click", async event => {
        event.stopPropagation();
        if (item.disabled) return;
        const startInput = dropdown?.querySelector(".openidm-clip-start");
        const endInput = dropdown?.querySelector(".openidm-clip-end");
        const startVal = startInput?.value.trim() || "";
        const endVal = endInput?.value.trim() || "";
        let clipRange = null;
        if (!info.direct && (startVal || endVal)) {
          const startSec = OpenIDM.parseTimecode(startVal);
          const endSec = OpenIDM.parseTimecode(endVal);
          if (startSec === null || endSec === null || endSec <= startSec) {
            toast("Isi waktu Mulai dan Selesai yang valid (contoh: 41:23 - 42:23).", "error");
            return;
          }
          clipRange = [startSec, endSec];
        }
        item.disabled = true;
        toast(clipRange ? "Memulai unduhan potongan…" : "Memulai unduhan…", "info");
        const payload = { url: info.url || location.href, format_id: format.format_id, category: format.category || info.category || "Video", filesize: format.filesize || 0 };
        if (format.direct || info.direct) { payload.kind = "direct"; payload.contentType = format.contentType || ""; payload.filename = info.filename; }
        else {
          payload.title = info.title;
          const title = (info.title || "video").replace(/[\\/*?:"<>|]/g, "").trim();
          const resolution = format.resolution;
          const resTag = resolution && !["Default", "Original", "Audio"].includes(resolution) ? ` [${resolution}]` : "";
          const clipTag = clipRange ? ` [${OpenIDM.formatClipTag(clipRange[0], clipRange[1])}]` : "";
          if (clipRange) payload.format_id = `${format.format_id}@${clipRange[0]}-${clipRange[1]}`;
          payload.filename = `${title}${resTag}${clipTag}.${format.ext || "mp4"}`;
        }
        try {
          const response = await send({ action: "DOWNLOAD_VIDEO", payload });
          toast(response.engine === "browser" ? "Unduhan dimulai di Chrome." : clipRange ? "Unduhan potongan ditambahkan ke antrean OpenIDM Desktop." : "Unduhan ditambahkan ke antrean OpenIDM Desktop.");
          dropdown?.classList.remove("open");
        } catch (error) { toast(error.message, "error"); }
        finally { item.disabled = false; }
      });
      container.append(item);
    }
  }
  function attach(container, player) {
    if (panels.has(player)) return;
    const panel = document.createElement("div");
    panel.className = "openidm-floating-panel";
    panel.innerHTML = `<button class="openidm-btn-pill" type="button" aria-expanded="false"><svg class="openidm-play-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M12 3v12m-5-5 5 5 5-5M5 16v5h14v-5"/></svg><span class="openidm-btn-text">Download this video</span></button><button class="openidm-close-btn" type="button" aria-label="Sembunyikan tombol OpenIDM">×</button><div class="openidm-dropdown"><div class="openidm-dropdown-header">Pilih kualitas video</div><div class="openidm-clip-bar"><div class="openidm-clip-top"><span>Potong klip (opsional)</span><button class="openidm-clip-now" type="button">Dari waktu video</button></div><div class="openidm-clip-row"><input class="openidm-clip-input openidm-clip-start" type="text" inputmode="numeric" placeholder="Mulai 00:00" aria-label="Waktu mulai klip"><span class="openidm-clip-dash">-</span><input class="openidm-clip-input openidm-clip-end" type="text" inputmode="numeric" placeholder="Selesai 01:00" aria-label="Waktu selesai klip"></div></div><div class="openidm-dropdown-list" aria-live="polite"></div></div>`;
    // Mount outside the player: its overlays, clipping and event handlers must not swallow clicks.
    panel.style.setProperty("position", "fixed", "important");
    panel.style.setProperty("pointer-events", "auto", "important");
    panels.set(player, { panel, container });
    sizes.observe(player);
    document.body.append(panel);
    positionPanels();
    const trigger = panel.querySelector(".openidm-btn-pill");
    const dropdown = panel.querySelector(".openidm-dropdown");
    const clipNowBtn = panel.querySelector(".openidm-clip-now");
    const startInput = panel.querySelector(".openidm-clip-start");
    const endInput = panel.querySelector(".openidm-clip-end");
    if (player.tagName !== "VIDEO" && clipNowBtn) clipNowBtn.hidden = true;
    clipNowBtn?.addEventListener("click", event => {
      event.preventDefault();
      event.stopPropagation();
      const startSec = Math.max(0, Math.floor(player.currentTime || 0));
      const rawDur = Number.isFinite(player.duration) && player.duration > startSec ? Math.floor(player.duration) : startSec + 60;
      const endSec = Math.max(startSec + 1, Math.min(startSec + 60, rawDur));
      if (startInput) startInput.value = formatClock(startSec);
      if (endInput) endInput.value = formatClock(endSec);
    });
    for (const input of [startInput, endInput]) {
      if (!input) continue;
      for (const type of ["keydown", "keyup", "keypress"]) {
        input.addEventListener(type, event => {
          if (event.key !== "Escape") event.stopPropagation();
        });
      }
    }
    let loading = false;
    trigger.addEventListener("click", async event => {
      event.preventDefault();
      event.stopPropagation();
      const open = dropdown.classList.toggle("open");
      trigger.setAttribute("aria-expanded", String(open));
      if (open && !loading) {
        loading = true;
        try { await loadFormats(panel.querySelector(".openidm-dropdown-list"), player); }
        finally { loading = false; }
      }
    });
    // Keep player click handlers from consuming panel interactions or toggling playback.
    for (const type of ["pointerdown", "mousedown", "mouseup", "dblclick"]) panel.addEventListener(type, event => event.stopPropagation());
    panel.addEventListener("click", event => event.stopPropagation());
    panel.querySelector(".openidm-close-btn").addEventListener("click", event => { event.preventDefault(); event.stopPropagation(); panel.hidden = true; panel.style.setProperty("display", "none", "important"); });
    panel.addEventListener("keydown", event => {
      if (event.key === "Escape") { dropdown.classList.remove("open"); trigger.setAttribute("aria-expanded", "false"); trigger.focus(); }
    });
  }
  function positionPanels() {
    for (const [player, { panel, container }] of panels) {
      if (!player.isConnected) { sizes.unobserve(player); panel.remove(); panels.delete(player); continue; }
      const root = document.fullscreenElement?.contains(player) ? document.fullscreenElement : document.body;
      if (panel.parentElement !== root) root.append(panel);
      const rect = player.getBoundingClientRect();
      panel.style.setProperty("top", `${Math.max(4, rect.top + 12)}px`, "important");
      panel.style.setProperty("right", `${Math.max(4, innerWidth - rect.right + 14)}px`, "important");
      panel.style.visibility = rect.width && rect.height && rect.bottom > 0 && rect.top < innerHeight ? "visible" : "hidden";
    }
  }
  let positionFrame;
  function schedulePosition() {
    if (positionFrame) return;
    positionFrame = requestAnimationFrame(() => { positionFrame = null; positionPanels(); });
  }
  addEventListener("scroll", schedulePosition, true);
  addEventListener("resize", schedulePosition);
  document.addEventListener("fullscreenchange", schedulePosition);
  function scan() {
    if (location.hostname.includes("youtube.com")) {
      const player = document.getElementById("movie_player");
      if (player) {
        const video = player.querySelector("video");
        if (video) attach(player, video);
      }
      return;
    }
    if (location.hostname === "drive.google.com") {
      if (!document.getElementById("openidm-gdrive-btn")) {
        const pill = document.createElement("button");
        pill.id = "openidm-gdrive-btn";
        pill.className = "openidm-btn-pill";
        pill.textContent = "Buka di OpenIDM Desktop";
        pill.addEventListener("click", () => send({ action: "OPEN_DASHBOARD", url: location.href }).catch(error => toast(error.message, "error")));
        document.body.append(pill);
      }
      if (!OpenIDM.driveFileUrl(location.href)) return;
      // Drive's poster is above its player iframe. Put a panel in this document as well,
      // so downloading works before playback, even when the iframe's own button is covered.
      if (/\.(mp4|webm|mkv|mov|avi|m4v|flv)\b/i.test(document.title)) {
        const frames = [...document.querySelectorAll("iframe")].filter(frame => {
          const rect = frame.getBoundingClientRect();
          return rect.width >= 240 && rect.height >= 140;
        }).sort((a, b) => {
          const ra = a.getBoundingClientRect(), rb = b.getBoundingClientRect();
          return rb.width * rb.height - ra.width * ra.height;
        });
        if (frames[0]) attach(frames[0], frames[0]);
      }
    }
    for (const video of document.querySelectorAll("video")) {
      const rect = video.getBoundingClientRect();
      if (rect.width >= 240 && rect.height >= 140) attach(video.closest("#movie_player, .html5-video-player") || video.parentElement, video);
    }
    for (const frame of document.querySelectorAll("iframe")) {
      const src = frame.getAttribute("data-litespeed-src") || frame.getAttribute("src") || frame.getAttribute("data-src") || "";
      try {
        const host = new URL(src, location.href).hostname;
        if (OpenIDM.driveFileUrl(new URL(src, location.href).href) || ["dailymotion.com", "youtube.com", "youtube-nocookie.com", "youtu.be", "ok.ru", "odnoklassniki.ru", "vimeo.com"].some(d => host === d || host.endsWith(`.${d}`))) {
          attach(frame.closest(".player-embed, .video-content, .player-area, .video-container, .embed-responsive") || frame.parentElement, frame);
        }
      } catch { /* Ignore malformed embedded player URLs. */ }
    }
  }
  let scanTimer;
  new MutationObserver(() => {
    clearTimeout(scanTimer);
    schedulePosition();
    scanTimer = setTimeout(scan, 200);
  }).observe(document.body, { childList: true, subtree: true });
  document.addEventListener("click", event => {
    for (const panel of document.querySelectorAll(".openidm-floating-panel")) {
      if (!panel.contains(event.target)) {
        panel.querySelector(".openidm-dropdown")?.classList.remove("open");
        panel.querySelector(".openidm-btn-pill")?.setAttribute("aria-expanded", "false");
      }
    }
  });
  setInterval(() => {
    if (location.href === lastUrl) return;
    lastUrl = location.href;
    cache.clear();
    document.querySelectorAll(".openidm-dropdown.open").forEach(dropdown => dropdown.classList.remove("open"));
    document.querySelectorAll(".openidm-clip-input").forEach(input => { input.value = ""; });
    scan();
  }, 1000);
  scan();
})();
