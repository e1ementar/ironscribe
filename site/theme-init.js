(function () {
  var mode = "dark";
  try {
    if (window.localStorage.getItem("ironscribe-color-scheme") === "light") mode = "light";
  } catch (_err) {
    // Storage can be blocked in private browsing. Night is the default.
  }
  var root = document.documentElement;
  root.classList.add("js", "is-portal");
  root.setAttribute("data-theme", mode);
  root.style.colorScheme = mode;
  document.getElementById("meta-theme-color").setAttribute("content", mode === "light" ? "#a9cdf0" : "#0b1017");
})();
