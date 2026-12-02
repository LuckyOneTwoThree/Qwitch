(function () {
  try {
    var params = new URLSearchParams(window.location.search);
    if (params.get("view") === "tray") {
      document.documentElement.classList.add("tray-window");
    }
    var saved = localStorage.getItem("qwitch.theme");
    var prefersDark =
      window.matchMedia &&
      window.matchMedia("(prefers-color-scheme: dark)").matches;
    var isDark =
      saved === "dark" || ((saved === "system" || !saved) && prefersDark);
    document.documentElement.classList.toggle("dark", isDark);

    var prefLocale = localStorage.getItem("qwitch.locale");
    var resolvedLocale = "zh-CN";
    if (prefLocale === "zh-CN" || prefLocale === "zh-TW" || prefLocale === "en") {
      resolvedLocale = prefLocale;
    } else {
      var nav = (navigator.language || "").toLowerCase();
      if (
        nav.indexOf("zh-tw") === 0 ||
        nav.indexOf("zh-hk") === 0 ||
        nav.indexOf("zh-mo") === 0 ||
        nav.indexOf("hant") !== -1
      ) {
        resolvedLocale = "zh-TW";
      } else if (nav.indexOf("zh") === 0) {
        resolvedLocale = "zh-CN";
      } else if (nav) {
        resolvedLocale = "en";
      }
    }
    document.documentElement.lang = resolvedLocale;
  } catch (_) {}
})();