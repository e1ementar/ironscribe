(function () {
  var params = new URLSearchParams(window.location.search);
  var langParam = params.get("lang");
  if (langParam === "ru" && document.documentElement.lang !== "ru") {
    window.location.replace("ru/" + window.location.hash);
    return;
  }
  if (langParam === "en" && document.documentElement.lang !== "en") {
    window.location.replace("../" + window.location.hash);
    return;
  }

  var KEY = "ironscribe-color-scheme";
  var meta = document.querySelector('meta[name="color-scheme"]');
  var themeMeta = document.getElementById("meta-theme-color");
  var toggle = document.getElementById("theme-toggle");

  function currentRenderedScheme() {
    var attr = document.documentElement.getAttribute("data-theme");
    if (attr === "light" || attr === "dark") {
      return attr;
    }
    return window.matchMedia && window.matchMedia("(prefers-color-scheme: light)").matches
      ? "light"
      : "dark";
  }

  function applyScheme(mode, persist) {
    document.documentElement.setAttribute("data-theme", mode);
    document.documentElement.style.colorScheme = mode;
    if (meta) {
      meta.setAttribute("content", mode);
    }
    if (themeMeta) {
      themeMeta.setAttribute("content", mode === "light" ? "#f4ecdc" : "#12100e");
    }
    if (toggle) {
      toggle.setAttribute("aria-pressed", mode === "light" ? "true" : "false");
    }
    if (persist) {
      try {
        window.localStorage.setItem(KEY, mode);
      } catch (_err) {
        // Ignore storage errors in private browsing.
      }
    }
  }

  if (toggle) {
    toggle.setAttribute("aria-pressed", currentRenderedScheme() === "light" ? "true" : "false");
    toggle.addEventListener("click", function () {
      var next = currentRenderedScheme() === "dark" ? "light" : "dark";
      applyScheme(next, true);
    });
  }

  window.addEventListener("storage", function (ev) {
    if (ev.key === KEY && (ev.newValue === "light" || ev.newValue === "dark")) {
      applyScheme(ev.newValue, false);
    }
  });

  // Copy-to-clipboard buttons for code blocks
  var copyButtons = document.querySelectorAll("[data-copy-target]");
  copyButtons.forEach(function (btn) {
    btn.addEventListener("click", function () {
      var targetId = btn.getAttribute("data-copy-target");
      var codeEl = targetId ? document.getElementById(targetId) : null;
      if (!codeEl || !navigator.clipboard) {
        return;
      }
      var original = btn.textContent;
      navigator.clipboard.writeText(codeEl.textContent || "").then(function () {
        btn.textContent = btn.getAttribute("data-copied-label") || "Copied";
        window.setTimeout(function () {
          btn.textContent = original;
        }, 1600);
      });
    });
  });

  // Accessible tablist (ArrowLeft / ArrowRight / Home / End)
  var tablists = document.querySelectorAll('[role="tablist"]');
  tablists.forEach(function (list) {
    var tabs = Array.prototype.slice.call(list.querySelectorAll('[role="tab"]'));
    function activate(tab) {
      tabs.forEach(function (t) {
        var selected = t === tab;
        t.setAttribute("aria-selected", selected ? "true" : "false");
        t.setAttribute("tabindex", selected ? "0" : "-1");
        var panelId = t.getAttribute("aria-controls");
        var panel = panelId ? document.getElementById(panelId) : null;
        if (panel) {
          panel.hidden = !selected;
        }
      });
    }
    tabs.forEach(function (tab, idx) {
      tab.addEventListener("click", function () {
        activate(tab);
      });
      tab.addEventListener("keydown", function (ev) {
        var nextIdx = null;
        if (ev.key === "ArrowRight") {
          nextIdx = (idx + 1) % tabs.length;
        } else if (ev.key === "ArrowLeft") {
          nextIdx = (idx - 1 + tabs.length) % tabs.length;
        } else if (ev.key === "Home") {
          nextIdx = 0;
        } else if (ev.key === "End") {
          nextIdx = tabs.length - 1;
        }
        if (nextIdx !== null) {
          ev.preventDefault();
          activate(tabs[nextIdx]);
          tabs[nextIdx].focus();
        }
      });
    });
  });
})();
