/* URL classification shared by the worker, popup and regression tests. */
(function (root) {
  "use strict";
  const defaults = { mode: "auto", saveAs: false };
  function httpUrl(value) {
    try {
      const url = new URL(String(value).trim());
      return ["http:", "https:"].includes(url.protocol) && !url.username && !url.password ? url.href : null;
    } catch { return null; }
  }
  function corePage(value) {
    if (!httpUrl(value)) return false;
    const host = new URL(value).hostname;
    return [
      "youtube.com", "youtu.be", "youtube-nocookie.com", "tiktok.com", "instagram.com",
      "twitter.com", "x.com", "dailymotion.com", "vimeo.com", "facebook.com",
      "ok.ru", "odnoklassniki.ru", "bilibili.tv", "drive.google.com", "docs.google.com"
    ].some(d => host === d || host.endsWith(`.${d}`));
  }
  function isYoutubeUrl(value) {
    if (!httpUrl(value)) return false;
    const host = new URL(value).hostname;
    return ["youtube.com", "youtu.be", "youtube-nocookie.com"].some(d => host === d || host.endsWith(`.${d}`));
  }
  function driveFileUrl(value) {
    const valid = httpUrl(value);
    if (!valid) return null;
    const url = new URL(valid);
    if (!["drive.google.com", "docs.google.com", "drive.usercontent.google.com"].includes(url.hostname)) return null;
    const id = url.pathname.match(/^\/file\/d\/([\w-]+)(?:\/|$)/)?.[1] ||
      (["/open", "/uc", "/download"].includes(url.pathname) ? url.searchParams.get("id") : null);
    if (!id || !/^[\w-]+$/.test(id)) return null;
    return valid;
  }
  function driveDownloadUrl(value) {
    if (!driveFileUrl(value)) return null;
    const source = new URL(value);
    const id = source.pathname.match(/^\/file\/d\/([\w-]+)/)?.[1] || source.searchParams.get("id");
    const url = new URL("https://drive.usercontent.google.com/download");
    url.searchParams.set("id", id);
    url.searchParams.set("export", "download");
    url.searchParams.set("confirm", "t");
    for (const name of ["resourcekey", "authuser", "uuid", "at"]) if (source.searchParams.has(name)) url.searchParams.set(name, source.searchParams.get(name));
    return url.href;
  }
  function mediaKind(value, mime = "") {
    if (!httpUrl(value)) return null;
    const path = new URL(value).pathname.toLowerCase();
    mime = mime.toLowerCase().split(";")[0].trim();
    if (/\.(ts|m4s|cmfv|cmfa)$/.test(path) || /(?:^|\/)(?:segment|frag(?:ment)?)[-_\d]/.test(path)) return null;
    if (/\.(m3u8|mpd)$/.test(path) || /mpegurl|dash\+xml/.test(mime)) return "stream";
    if (mime.startsWith("video/") || /\.(mp4|webm|mkv|mov|avi|m4v|flv)$/.test(path)) return "video";
    if (mime.startsWith("audio/") || /\.(mp3|m4a|aac|flac|wav|ogg|opus)$/.test(path)) return "audio";
    return null;
  }
  function isDirect(value, mime = "", kind = "") {
    if (!httpUrl(value) || corePage(value)) return false;
    const path = new URL(value).pathname.toLowerCase();
    if (/\.(m3u8|mpd|ts|m4s|cmfv|cmfa)$/.test(path) || /mpegurl|dash\+xml/i.test(mime)) return false;
    return kind === "direct" || ["video", "audio"].includes(mediaKind(value, mime)) ||
      /\.(zip|rar|7z|tar|gz|bz2|pdf|docx?|xlsx?|pptx?|txt|csv|exe|msi|apk|dmg|iso|deb|png|jpe?g|webp)$/.test(path) ||
      /^(application\/(pdf|zip|octet-stream|x-7z-compressed)|image\/)/i.test(mime);
  }
  function safeFilename(value) {
    if (!value) return "";
    let name = String(value).split(/[\\/]/).pop().replace(/[<>:"|?*\x00-\x1f]/g, "").replace(/^\.+|[. ]+$/g, "").trim().slice(0, 180).replace(/[. ]+$/g, "");
    if (/^(con|prn|aux|nul|com[1-9]|lpt[1-9])(?:\.|$)/i.test(name)) name = `_${name}`;
    return name;
  }
  function parseTimecode(value) {
    const raw = String(value ?? "").trim();
    if (!raw) return null;
    if (/^\d+$/.test(raw)) {
      const sec = Number(raw);
      return Number.isSafeInteger(sec) && sec <= 86400 ? sec : null;
    }
    const parts = raw.split(":");
    if (parts.length !== 2 && parts.length !== 3) return null;
    if (!parts.every(p => /^\d{1,2}$/.test(p))) return null;
    const nums = parts.map(Number);
    if (nums.length === 2) {
      const [m, s] = nums;
      if (s >= 60) return null;
      const total = m * 60 + s;
      return total <= 86400 ? total : null;
    }
    const [h, m, s] = nums;
    if (m >= 60 || s >= 60) return null;
    const total = h * 3600 + m * 60 + s;
    return total <= 86400 ? total : null;
  }
  function formatClipTag(startSec, endSec) {
    const fmt = (total) => {
      const s = Math.max(0, Math.floor(Number(total) || 0));
      const h = Math.floor(s / 3600);
      const m = Math.floor((s % 3600) / 60);
      const sec = s % 60;
      const pad = (n) => String(n).padStart(2, "0");
      return h > 0 ? `${h}h${pad(m)}m${pad(sec)}s` : `${pad(m)}m${pad(sec)}s`;
    };
    return `${fmt(startSec)}-${fmt(endSec)}`;
  }
  root.OpenIDM = { defaults, httpUrl, corePage, isYoutubeUrl, driveFileUrl, driveDownloadUrl, mediaKind, isDirect, safeFilename, parseTimecode, formatClipTag };
})(globalThis);
