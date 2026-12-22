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
  var root = document.documentElement;
  var toggle = document.getElementById("theme-toggle");
  var calm = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  var world = null;

  function applyTheme(mode) {
    root.setAttribute("data-theme", mode);
    root.style.colorScheme = mode;
    document.getElementById("meta-theme-color").setAttribute("content", mode === "light" ? "#a9cdf0" : "#0b1017");
    toggle.setAttribute("aria-pressed", String(mode === "light"));
    if (world) world.theme(mode === "light");
  }
  toggle.setAttribute("aria-pressed", String(root.getAttribute("data-theme") === "light"));
  toggle.addEventListener("click", function () {
    var mode = root.getAttribute("data-theme") === "light" ? "dark" : "light";
    applyTheme(mode);
    try {
      window.localStorage.setItem(KEY, mode);
    } catch (_err) {
      // The choice just won't be remembered.
    }
  });
  window.addEventListener("storage", function (ev) {
    if (ev.key === KEY && (ev.newValue === "light" || ev.newValue === "dark")) applyTheme(ev.newValue);
  });

  // Scrolling walks the party through the stops and replays the chat.
  var scenes = Array.prototype.slice.call(document.querySelectorAll(".hero, .stop"));
  var messages = Array.prototype.slice.call(document.querySelectorAll(".msg"));
  var voteKeys = Array.prototype.slice.call(document.querySelectorAll("[data-vote]"));
  var log = document.querySelector(".log");
  var vote = null; // the visitor's choice
  var LEAVE = 0.74; // share of a stop after which the camera moves on
  var TIE = 3.66;
  var ROLL = 2.3;
  var rolled = false;
  var shown = "";

  function progress() {
    var middle = window.innerHeight / 2;
    for (var i = scenes.length - 1; i >= 0; i--) {
      var box = scenes[i].getBoundingClientRect();
      if (box.top <= middle) return i + Math.min(0.999, (middle - box.top) / box.height);
    }
    return 0;
  }

  function update() {
    var p = progress();
    var i = Math.floor(p);
    var leaving = i === 0 ? 0.55 : LEAVE;
    var t = Math.max(0, (p - i - leaving) / (1 - leaving));
    var branch = vote || "bridge";
    var visible = messages.filter(function (m) {
      var when = m.getAttribute("data-when");
      return (
        Number(m.getAttribute("data-at")) <= p &&
        (!when || when === branch || when === "voted-" + vote || (when === "tie" && !vote))
      );
    });
    var key = visible.map(function (m) { return messages.indexOf(m); }).join();
    if (key !== shown) {
      shown = key;
      messages.forEach(function (m) { m.hidden = visible.indexOf(m) < 0; });
      log.scrollTop = log.scrollHeight;
    }
    voteKeys.forEach(function (b) {
      b.disabled = p >= TIE;
      b.setAttribute("aria-pressed", String(b.getAttribute("data-vote") === (vote || (p >= TIE ? "bridge" : ""))));
    });
    if (!world) return;
    world.branch(branch);
    world.go(Math.min(scenes.length - 1, i + t * t * (3 - 2 * t)));
    if (p >= ROLL && !rolled) world.roll();
    if (p < ROLL && rolled) world.unroll();
    rolled = p >= ROLL;
  }

  voteKeys.forEach(function (b) {
    b.addEventListener("click", function () {
      vote = b.getAttribute("data-vote");
      update();
      window.setTimeout(function () {
        document.getElementById("road").scrollIntoView({ behavior: calm ? "auto" : "smooth" });
      }, 1100);
    });
  });
  window.addEventListener("scroll", update, { passive: true });
  window.addEventListener("resize", update);
  update();

  // The world is decoration: without WebGL the page keeps a painted still of it.
  var base = root.getAttribute("data-asset-base") || "";
  var canvas = document.getElementById("world");
  Promise.all([
    import(new URL(base + "world.mjs", document.baseURI).href),
    document.fonts.load("900 74px Alegreya", "14"),
    document.fonts.load("500 29px Alegreya", document.querySelector(".msg.bot").textContent),
  ])
    .then(function (loaded) {
      var story = Array.prototype.map
        .call(document.querySelectorAll(".msg.bot:not([data-when]) p:not([class])"), function (p) { return p.textContent; })
        .join(" ");
      world = loaded[0].createWorld(canvas, { calm: calm, story: story });
      world.theme(root.getAttribute("data-theme") === "light", true);
      update();
      canvas.classList.add("is-ready");
    })
    .catch(function (err) {
      console.info("3D view unavailable, showing the still picture.", err);
      root.classList.add("no-world");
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
