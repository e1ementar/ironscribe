(function () {
  var meta = document.querySelector('meta[name="color-scheme"]');
  var themeMeta = document.getElementById("meta-theme-color");
  var stored = null;
  try {
    stored = window.localStorage.getItem("ironscribe-color-scheme");
  } catch (_err) {
    stored = null;
  }
  var mode = stored === "light" || stored === "dark" ? stored : "dark";
  if (meta) {
    meta.setAttribute("content", stored === "light" || stored === "dark" ? stored : "dark light");
  }
  document.documentElement.setAttribute("data-theme", mode);
  document.documentElement.style.colorScheme = mode;
  if (themeMeta) {
    themeMeta.setAttribute("content", mode === "light" ? "#f4ecdc" : "#12100e");
  }
})();
