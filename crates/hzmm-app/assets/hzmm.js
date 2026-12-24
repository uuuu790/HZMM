// The page side of the Rust UI. Dioxus owns the DOM; this script only does
// what the React components did straight on the DOM: pointer-driven CSS
// variables, class toggles on <html>, the theme reveal, the splash hand-off
// and the keys the app listens for on the whole window, and presses on links
// (the app opens them). It never changes what Dioxus rendered beyond custom
// properties, these classes, hiding a marked picture that fails to load, and
// keeping the newer text of a field (below).
(function () {
  'use strict'
  var hzmm = (window.hzmm = window.hzmm || {})
  var root = document.documentElement

  // Restarts a one-shot animation class (React: remove, reflow, add).
  hzmm.restartAnimation = function (id, cls) {
    var el = document.getElementById(id)
    if (!el) return
    el.classList.remove(cls)
    void el.offsetWidth
    el.classList.add(cls)
  }

  // ── Text fields (src/hooks/field.rs) ───────────────────────────────────
  // The app writes its text back into a field some time after each edit.
  // When the player has typed on by then, that text is an older one and is
  // left out: `data-edits`, written just before it, says how many edits the
  // app had seen, and `hzmmEdits` how many there have been. The app's text
  // for the last one follows. Counted afresh each time the field is used.
  document.addEventListener('input', function (e) {
    var el = e.target
    if (!(el instanceof Element) || !el.hasAttribute('data-edits')) return
    if (el.hzmmEdits === undefined) el.hzmmEdits = Number(el.getAttribute('data-edits'))
    el.hzmmEdits += 1
  }, true)
  document.addEventListener('focusout', function (e) {
    e.target.hzmmEdits = undefined
  }, true)
  ;[HTMLInputElement, HTMLTextAreaElement].forEach(function (type) {
    var value = Object.getOwnPropertyDescriptor(type.prototype, 'value')
    Object.defineProperty(type.prototype, 'value', {
      configurable: true,
      enumerable: value.enumerable,
      get: value.get,
      set: function (text) {
        if (Number(this.getAttribute('data-edits')) < this.hzmmEdits) return
        value.set.call(this, text)
      }
    })
  })

  // ── Ambient motion (hooks/useAmbientMotion.js) ─────────────────────────
  // Pauses the decorative infinite loops (background light, logo breath,
  // launch glow) whenever nobody is watching: window unfocused or hidden, no
  // input for IDLE_MS, or reduced motion requested. While any of them runs,
  // Chromium keeps producing frames and every frame re-blurs all the
  // backdrop-filter glass on screen. Elements opt in through the
  // `.ambient-paused` selectors in styles/app-styles.css.
  ;(function () {
    var IDLE_MS = 8000
    var reduceMotion = window.matchMedia ? window.matchMedia('(prefers-reduced-motion: reduce)') : null
    var lastActivity = Date.now()
    var timer = null
    function isAway() {
      return document.hidden || !document.hasFocus() || !!(reduceMotion && reduceMotion.matches)
    }
    function check() {
      clearTimeout(timer)
      timer = null
      var idleFor = Date.now() - lastActivity
      var paused = isAway() || idleFor >= IDLE_MS
      root.classList.toggle('ambient-paused', paused)
      if (!paused) timer = setTimeout(check, IDLE_MS - idleFor)
    }
    function onActivity() {
      lastActivity = Date.now()
      if (!timer) check()
    }
    function onAttention() {
      lastActivity = Date.now()
      check()
    }
    ;['pointermove', 'pointerdown', 'keydown', 'wheel'].forEach(function (ev) {
      window.addEventListener(ev, onActivity, { passive: true })
    })
    window.addEventListener('focus', onAttention)
    window.addEventListener('blur', check)
    document.addEventListener('visibilitychange', onAttention)
    if (reduceMotion && reduceMotion.addEventListener) reduceMotion.addEventListener('change', check)
    check()
  })()

  function ancestors(target, selector) {
    var list = []
    var el = target instanceof Element ? target.closest(selector) : null
    while (el) {
      list.push(el)
      el = el.parentElement ? el.parentElement.closest(selector) : null
    }
    return list
  }

  // ── Glass card glow (components/common/GlassCard.jsx) ──────────────────
  // The glow follows the mouse in % of the card and goes back to the centre
  // when the mouse leaves it. Nested cards each follow, as React's bubbling
  // handlers did.
  ;(function () {
    var hovered = []
    function reset(el) {
      el.style.setProperty('--glow-x', '50%')
      el.style.setProperty('--glow-y', '50%')
    }
    function track(target) {
      var now = ancestors(target, '.glass-glow')
      hovered.forEach(function (el) {
        if (now.indexOf(el) === -1) reset(el)
      })
      hovered = now
    }
    document.addEventListener('mouseover', function (e) { track(e.target) })
    document.documentElement.addEventListener('mouseleave', function () { track(null) })
    document.addEventListener('mousemove', function (e) {
      ancestors(e.target, '.glass-glow').forEach(function (el) {
        var r = el.getBoundingClientRect()
        if (!r.width || !r.height) return
        el.style.setProperty('--glow-x', ((e.clientX - r.left) / r.width) * 100 + '%')
        el.style.setProperty('--glow-y', ((e.clientY - r.top) / r.height) * 100 + '%')
      })
    })
  })()

  // ── Liquid glass highlight (components/common/LiquidGlass.jsx) ─────────
  // The specular highlight follows the pointer (CSS reads --lg-x / --lg-y).
  document.addEventListener('pointermove', function (e) {
    ancestors(e.target, '.lg').forEach(function (el) {
      var r = el.getBoundingClientRect()
      el.style.setProperty('--lg-x', e.clientX - r.left + 'px')
      el.style.setProperty('--lg-y', e.clientY - r.top + 'px')
    })
  })

  // ── Launch button (components/layout/Sidebar.jsx) ──────────────────────
  // On hover the icon and label slide so that together they sit centred in
  // the button; measured on entry. Not while the button is disabled (game
  // running or launching).
  document.addEventListener('mouseover', function (e) {
    var btn = e.target instanceof Element ? e.target.closest('.launch-hover') : null
    if (!btn || (e.relatedTarget instanceof Node && btn.contains(e.relatedTarget))) return
    if (btn.disabled) return
    var icon = btn.querySelector('.icon-mover')
    var text = btn.querySelector('.launch-text')
    if (!icon) return
    var btnRect = btn.getBoundingClientRect()
    var btnCenter = btnRect.width / 2
    var iconRect = icon.getBoundingClientRect()
    var textRect = text ? text.getBoundingClientRect() : null
    var groupLeft = iconRect.left - btnRect.left
    var groupRight = textRect ? textRect.right - btnRect.left : iconRect.right - btnRect.left
    var offset = btnCenter - (groupLeft + groupRight) / 2
    btn.style.setProperty('--icon-center', 'translateX(' + offset + 'px)')
    btn.style.setProperty('--content-center', 'translateX(' + offset + 'px)')
  })

  // ── Content scroll area (App.jsx handleContentScroll) ──────────────────
  // Shows the scrollbar thumb while scrolling (hidden 700 ms after the last
  // scroll) and fades the top edge only while scrolled.
  ;(function () {
    var idle = null
    document.addEventListener(
      'scroll',
      function (e) {
        var el = e.target
        if (!(el instanceof Element) || el.id !== 'hzmm-scroll') return
        el.classList.add('is-scrolling')
        el.classList.toggle('scroll-top-fade', el.scrollTop > 2)
        clearTimeout(idle)
        idle = setTimeout(function () { el.classList.remove('is-scrolling') }, 700)
      },
      true
    )
  })()

  // Mouse presses outside some elements (a menu and its button: menus close
  // on them): sent to the app until the first element, once seen, is gone
  // from the page.
  hzmm.watchOutside = function (ids, dioxus) {
    var seen = !!document.getElementById(ids[0])
    function onDown(e) {
      if (!document.getElementById(ids[0])) {
        if (seen) document.removeEventListener('mousedown', onDown)
        return
      }
      seen = true
      var inside = ids.some(function (id) {
        var el = document.getElementById(id)
        return el && el.contains(e.target)
      })
      if (!inside) dioxus.send(true)
    }
    document.addEventListener('mousedown', onDown)
  }

  // Escape while a dropdown's list (the element `id`) is open closes only the
  // list: a window capture listener runs before the document-level Escape
  // below, which would close the whole dialog and drop its unsaved edits.
  // Listens until the list, once seen, is gone from the page.
  hzmm.watchPanelEscape = function (id, dioxus) {
    var seen = !!document.getElementById(id)
    function onKey(e) {
      if (!document.getElementById(id)) {
        if (seen) window.removeEventListener('keydown', onKey, true)
        return
      }
      seen = true
      if (e.key !== 'Escape' || e.isComposing) return
      e.preventDefault()
      e.stopPropagation()
      dioxus.send(true)
    }
    window.addEventListener('keydown', onKey, true)
  }

  // Keybind capture (config editor): while a key button records, every
  // keydown is the binding's and goes no further, Escape included (it
  // cancels). Recording is tied to focus: a key pressed once focus has left
  // the button stops it and goes through. One recorder at a time.
  var recorder = null
  var recorderId = null
  // Stops the recorder of button `id` (any recorder without one).
  hzmm.stopKeyRecording = function (id) {
    if (!recorder || (id !== undefined && id !== recorderId)) return
    window.removeEventListener('keydown', recorder, true)
    recorder = null
    recorderId = null
  }
  hzmm.recordKeys = function (id, dioxus) {
    hzmm.stopKeyRecording()
    var button = document.getElementById(id)
    if (button) button.focus()
    var mine = function (e) {
      if (!button || document.activeElement !== button) {
        hzmm.stopKeyRecording(id)
        dioxus.send({ stop: true })
        return
      }
      e.preventDefault()
      e.stopPropagation()
      if (e.key === 'Escape') {
        hzmm.stopKeyRecording(id)
        dioxus.send({ stop: true })
        return
      }
      dioxus.send({ keyCode: e.keyCode || 0, code: e.code || '', ctrl: e.ctrlKey, shift: e.shiftKey, alt: e.altKey })
    }
    recorder = mine
    recorderId = id
    window.addEventListener('keydown', mine, true)
  }
  // Files dragged over the window must not open in it (App.jsx).
  function preventDrag(e) {
    e.preventDefault()
    if (e.dataTransfer) e.dataTransfer.dropEffect = 'copy'
  }
  window.addEventListener('dragover', preventDrag)
  window.addEventListener('drop', preventDrag)

  // ── Keys the app handles window-wide ───────────────────────────────────
  // Escape (useEscapeKey: not while an IME is composing), Ctrl+= / Ctrl+- /
  // Ctrl+0 for the zoom (App.jsx), the window keys of Electron's default
  // menu, which 1.x's frameless window kept (Ctrl+W closes as the caption's
  // X does, Ctrl+M minimizes, F11 toggles full screen), and window resizes.
  // The app decides what they do.
  hzmm.keyBridge = function (dioxus) {
    // Window resizes too (maximize / restore changes the caption's glyph).
    var resizeQueued = false
    window.addEventListener('resize', function () {
      if (resizeQueued) return
      resizeQueued = true
      requestAnimationFrame(function () {
        resizeQueued = false
        dioxus.send('resize')
      })
    })
    document.addEventListener('keydown', function (e) {
      if (e.key === 'Escape') {
        if (e.isComposing || e.keyCode === 229) return
        dioxus.send('escape')
        return
      }
      // As menu accelerators: only for a key the page left alone, with no
      // other modifier held; matched on the key's code, so other keyboard
      // layouts work too. A key held down doesn't repeat them.
      if (!e.defaultPrevented && !e.repeat && !e.shiftKey && !e.altKey && !e.metaKey) {
        var windowKey = null
        if (e.ctrlKey && e.keyCode === 87) windowKey = 'close-window'
        else if (e.ctrlKey && e.keyCode === 77) windowKey = 'minimize-window'
        else if (!e.ctrlKey && e.keyCode === 122) windowKey = 'toggle-full-screen'
        if (windowKey) {
          e.preventDefault()
          dioxus.send(windowKey)
          return
        }
      }
      if (!e.ctrlKey || e.metaKey || e.altKey) return
      if (e.key === '=' || e.key === '+') {
        e.preventDefault()
        dioxus.send('zoom-in')
      } else if (e.key === '-' || e.key === '_') {
        e.preventDefault()
        dioxus.send('zoom-out')
      } else if (e.key === '0') {
        e.preventDefault()
        dioxus.send('zoom-reset')
      }
    })
  }

  // After a zoom change: the window width the content needs when it now
  // overflows sideways (App.jsx handleSetUiZoom), in window units; 0 if it
  // fits. Measured on the next frame, after the reflow.
  hzmm.neededWindowWidth = function (zoom) {
    return new Promise(function (resolve) {
      requestAnimationFrame(function () {
        var area = document.getElementById('hzmm-scroll')
        if (area && area.scrollWidth > area.clientWidth + 1) {
          var neededInner = window.innerWidth + (area.scrollWidth - area.clientWidth)
          resolve(Math.ceil(neededInner * zoom))
        } else {
          resolve(0)
        }
      })
    })
  }

  // ── Theme switch (hooks/useTheme.js) ───────────────────────────────────
  // The new colours open as a circle from the clicked swatch while the old
  // view dims slightly; a switch during a reveal skips that reveal.
  var activeTransition = null
  hzmm.changeTheme = function (vars, anchorId) {
    function apply() {
      Object.keys(vars).forEach(function (k) { root.style.setProperty(k, vars[k]) })
    }
    if (activeTransition) {
      activeTransition.skipTransition()
      activeTransition = null
    }
    var anchor = anchorId ? document.getElementById(anchorId) : null
    if (!anchor || !document.startViewTransition) {
      apply()
      return
    }
    var rect = anchor.getBoundingClientRect()
    var x = rect.left + rect.width / 2
    var y = rect.top + rect.height / 2
    var maxDist = Math.max(
      Math.hypot(x, y),
      Math.hypot(window.innerWidth - x, y),
      Math.hypot(x, window.innerHeight - y),
      Math.hypot(window.innerWidth - x, window.innerHeight - y)
    )
    var duration = 1000
    var easing = 'cubic-bezier(0.22, 0.61, 0.36, 1)'
    var transition = document.startViewTransition(apply)
    activeTransition = transition
    transition.finished.then(function () {
      if (activeTransition === transition) activeTransition = null
    })
    transition.ready
      .then(function () {
        root.animate(
          [
            { clipPath: 'circle(0px at ' + x + 'px ' + y + 'px)' },
            { clipPath: 'circle(' + maxDist + 'px at ' + x + 'px ' + y + 'px)' },
          ],
          { duration: duration, easing: easing, pseudoElement: '::view-transition-new(root)' }
        )
        root.animate(
          [
            { filter: 'brightness(1)', opacity: 1 },
            { filter: 'brightness(0.96)', opacity: 0.98 },
          ],
          { duration: duration, easing: easing, pseudoElement: '::view-transition-old(root)' }
        )
      })
      .catch(function () { /* skipped by a newer switch */ })
  }

  // ── Splash hand-off (App.jsx init) ─────────────────────────────────────
  // Called once loading is done. The circling droplets swirl into a pool
  // (splash.js form()); as it lands, a liquid wave opens the backdrop from it
  // out past the window's far corner onto the interface while the logo spins
  // in; once formed, the logo flies onto the sidebar slot, measured then so
  // the layout has settled. Falls back to a plain fade when there is nowhere
  // to land or motion is reduced. Never waits on the splash for more than a
  // few seconds. Resolves once the splash is gone.
  function delay(ms, value) {
    return new Promise(function (r) { setTimeout(function () { r(value) }, ms) })
  }
  // The full splash has played to the end on screen: later launches of this
  // version play the short one (index.html reads this before it paints).
  function rememberFullSplash() {
    var launch = window.hzmmSplashLaunch
    if (!launch || launch.mode !== 'full' || !launch.version || document.visibilityState !== 'visible') return
    try { localStorage.setItem('hzmm.splashFull', launch.version) } catch (e) { /* the full one plays again */ }
  }
  hzmm.finishSplash = function () {
    var splash = document.getElementById('splash-screen')
    if (!splash) return Promise.resolve()
    var form
    try {
      form = Promise.resolve(window.hzmmSplash && window.hzmmSplash.form && window.hzmmSplash.form())
    } catch (e) {
      form = Promise.resolve(null)
    }
    return Promise.race([form.catch(function () { return null }), delay(4000, null)]).then(function (formResult) {
      var logoFormed = Promise.race([(formResult && formResult.formed) || Promise.resolve(), delay(1500)])
      var target = document.querySelector('[data-app-logo]')
      var logo = document.getElementById('splash-logo')
      var reduceMotion = window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches
      if (target && target.getBoundingClientRect().width && logo && !reduceMotion) {
        var c = logo.getBoundingClientRect()
        var cx = c.left + c.width / 2
        var cy = c.top + c.height / 2
        var far = Math.hypot(Math.max(cx, window.innerWidth - cx), Math.max(cy, window.innerHeight - cy))
        splash.style.setProperty('--hole-x', cx + 'px')
        splash.style.setProperty('--hole-y', cy + 'px')
        splash.style.setProperty('--hole-end', Math.ceil(far + 140) + 'px')
        root.classList.add('splash-handoff')
        splash.classList.add('handoff')
        return logoFormed.then(function () {
          var from = logo.getBoundingClientRect()
          var to = target.getBoundingClientRect()
          splash.style.setProperty('--fly-x', to.left + to.width / 2 - (from.left + from.width / 2) + 'px')
          splash.style.setProperty('--fly-y', to.top + to.height / 2 - (from.top + from.height / 2) + 'px')
          splash.style.setProperty('--fly-s', String(to.width / from.width))
          splash.classList.add('fly')
          return delay(720).then(function () {
            root.classList.remove('splash-handoff')
            splash.remove()
            rememberFullSplash()
          })
        })
      }
      splash.classList.add('exit')
      return delay(650).then(function () { splash.remove() })
    })
  }

  // ── Links (README and mod descriptions are HTML) ───────────────────────
  // A press on a link never acts in the page: left alone it would navigate
  // the window or ask for a new one, and Dioxus would hand the href to the
  // system's opener unchecked. Every click on a link or an image map's area
  // (with Ctrl, Shift or Alt too, or Enter on it) and every middle click
  // stops here and, once the app listens (linkBridge), goes to it: the app
  // opens what the React app's handlers and Electron opened, through
  // shell:open-external's checks. (The app's own controls are buttons: a
  // link's own onclick would never run.)
  var sendLink = null
  // The href as 1.x's page resolved it, this browser's own parser standing
  // in for 1.x's: that page was a file: URL, where only an href naming http
  // or https itself led to a web page (a relative one, "//host/x" too, led
  // to a file: URL). '' when it is no URL at all.
  function onLegacyPage(href) {
    try {
      return new URL(href, 'file:///index.html').href
    } catch (err) {
      return ''
    }
  }
  function onLinkPress(e, middle) {
    var link = e.target instanceof Element ? e.target.closest('a[href], area[href]') : null
    if (!link) return
    e.preventDefault()
    e.stopPropagation()
    var href = link.getAttribute('href')
    if (!href || !sendLink) return
    var target = link.getAttribute('target') || ''
    sendLink({
      href: href,
      url: onLegacyPage(href),
      middle: middle,
      area: link.localName === 'area',
      newWindow: e.ctrlKey || e.shiftKey || (target !== '' && !/^_(self|parent|top)$/i.test(target))
    })
  }
  document.addEventListener('click', function (e) { onLinkPress(e, false) }, true)
  document.addEventListener('auxclick', function (e) {
    if (e.button === 1) onLinkPress(e, true)
  }, true)
  hzmm.linkBridge = function (dioxus) {
    sendLink = function (press) { dioxus.send(press) }
  }

  // Pictures from the web (Nexus thumbnails and banners) that fail to load
  // disappear instead of showing a broken image, as their React onError did.
  // Load errors don't bubble, so this listens while they go down.
  document.addEventListener('error', function (e) {
    var img = e.target
    if (img instanceof HTMLImageElement && img.hasAttribute('data-hide-broken')) img.style.display = 'none'
  }, true)
})()
