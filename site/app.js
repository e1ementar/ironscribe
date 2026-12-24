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
  var motionQuery = window.matchMedia("(prefers-reduced-motion: reduce)");
  var calm = motionQuery.matches;
  var world = null;
  function onMotionChange(ev) {
    calm = ev.matches;
    if (world && world.setCalm) world.setCalm(calm);
  }
  if (motionQuery.addEventListener) motionQuery.addEventListener("change", onMotionChange);
  else if (motionQuery.addListener) motionQuery.addListener(onMotionChange);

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
  var tome = document.querySelector(".tome");
  var vote = null; // the visitor's choice
  // The camera travels while the scroll is between LEAVE of one stop and ARRIVE of the next.
  var ARRIVE = 0.16;
  var LEAVE = 0.66; // not before TIE, so a vote never changes the road under the party's feet
  var TIE = 3.66;
  var ROLL = 2.3;
  var rolled = false;
  var shown = "";

  // The hero is a phone with the town standing on its screen. Scrolling sinks the phone into
  // darkness, the town stays lit, and the world comes up around it.
  var pitch = document.querySelector(".pitch");
  var chat = document.querySelector(".chat");
  var dark = document.querySelector(".dark");
  var inside = null;
  var phoneBox = null;
  var span = function (v, a, b) { return Math.max(0, Math.min(1, (v - a) / (b - a))); };
  var ease = function (t) { return t * t * (3 - 2 * t); };

  function enterWorld(p) {
    var arrived = p >= 0.45;
    if (arrived !== inside) {
      inside = arrived;
      root.classList.toggle("is-portal", !arrived);
      chat.classList.toggle("is-forged", arrived);
    }
    pitch.style.opacity = 1 - span(p, 0.08, 0.3);
    pitch.style.visibility = p > 0.3 ? "hidden" : "visible";
    dark.style.opacity = arrived ? 1 - ease(span(p, 0.5, 0.76)) : ease(span(p, 0.14, 0.4));
    chat.style.opacity = arrived ? span(p, 0.6, 0.76) : 1;
    if (!world) return;
    if (!arrived || !phoneBox) {
      var box = chat.getBoundingClientRect();
      phoneBox = { x: box.left + box.width / 2, y: box.top + box.height * 0.4, width: box.width };
    }
    // With reduced motion the view changes while the screen is dark instead of flying.
    var enter = calm ? Number(p > 0.42) : ease(span(p, 0.38, 0.74));
    world.stage({ x: phoneBox.x, y: phoneBox.y, width: phoneBox.width, enter: enter, lit: span(p, 0.5, 0.8) });
  }

  function progress() {
    var middle = window.innerHeight / 2;
    var hero = scenes[0].getBoundingClientRect();
    if (hero.bottom > middle) return Math.min(0.999, Math.max(0, -hero.top / (hero.height - middle)));
    for (var i = scenes.length - 1; i > 0; i--) {
      var box = scenes[i].getBoundingClientRect();
      if (box.top <= middle) return i + Math.min(0.999, (middle - box.top) / box.height);
    }
    return 0;
  }

  function update() {
    var p = progress();
    var i = Math.max(0, Math.floor(p - ARRIVE));
    var t = i < scenes.length - 1 ? ease(span(p, i + LEAVE, i + 1 + ARRIVE)) : 0;
    // At a stop the scroll still turns the view, from -1 to 1, so it never feels stuck.
    var from = i ? -1 : 0;
    var turn = t ? 1 - 2 * t : from + (1 - from) * span(p, i ? i + ARRIVE : 0, i + LEAVE);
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
    }
    voteKeys.forEach(function (b) {
      b.disabled = p >= TIE;
      b.setAttribute("aria-pressed", String(b.getAttribute("data-vote") === (vote || (p >= TIE ? "bridge" : ""))));
    });
    enterWorld(p);
    if (!world) return;
    // Save power only when nothing of the world shows, or the camera visibly stutters to a stop.
    var cover = tome.getBoundingClientRect();
    world.quiet(cover.top <= 0 && cover.bottom >= window.innerHeight && cover.width > window.innerWidth * 0.95);
    world.branch(branch);
    world.go(i + (calm ? Math.round(t) : t), calm ? 0 : turn);
    if (p >= ROLL && !rolled) world.roll();
    if (p < ROLL && rolled) world.unroll();
    rolled = p >= ROLL;
  }

  voteKeys.forEach(function (b) {
    b.addEventListener("click", function () {
      vote = b.getAttribute("data-vote");
      update();
      window.setTimeout(function () {
        if (Math.floor(progress()) !== 3) return; // the visitor already went elsewhere
        document.getElementById("road").scrollIntoView({ behavior: calm ? "auto" : "smooth" });
      }, 1100);
    });
  });
  var queued = false;
  function schedule() {
    if (queued) return;
    queued = true;
    window.requestAnimationFrame(function () {
      queued = false;
      update();
    });
  }
  window.addEventListener("scroll", schedule, { passive: true });
  window.addEventListener("resize", function () {
    phoneBox = null;
    schedule();
  });
  update();

  // The world is decoration: without WebGL the page keeps a painted still of it.
  var base = root.getAttribute("data-asset-base") || "";
  var canvas = document.getElementById("world");
  Promise.all([
    import(new URL(base + "world.mjs", document.baseURI).href),
    document.fonts.load("900 74px Alegreya", "14").catch(function () { return null; }),
    document.fonts.load("500 29px Alegreya", document.querySelector(".msg.bot").textContent).catch(function () { return null; }),
  ])
    .then(function (loaded) {
      var story = Array.prototype.map
        .call(document.querySelectorAll(".msg.bot:not([data-when]) p:not([class])"), function (p) { return p.textContent; })
        .join(" ");
      world = loaded[0].createWorld(canvas, { calm: calm, story: story });
      world.theme(root.getAttribute("data-theme") === "light", true);
      update();
      // Decode the iron and paper now, not in the middle of the first scroll.
      var css = window.getComputedStyle(root);
      ["--frame", "--paper"].forEach(function (name) {
        var file = /[\w-]+\.webp/.exec(css.getPropertyValue(name));
        if (!file) return;
        var img = new Image();
        img.src = new URL(base + "assets/" + file[0], document.baseURI).href;
        img.decode().catch(function () {});
      });
      return world.ready;
    })
    .then(function () {
      canvas.classList.add("is-ready");
    })
    .catch(function (err) {
      console.warn("3D view unavailable, showing the still picture.", err);
      if (world && world.stop) world.stop();
      world = null;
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
