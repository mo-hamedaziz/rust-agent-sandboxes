// Live session updates (ADR-0028): the server renders each event as HTML; this only appends it.
// On a dropped connection it reconnects from the last event it saw, so nothing repeats.
(function () {
  "use strict";
  var box = document.getElementById("events");
  if (!box || !window.EventSource) return;
  var base = box.dataset.stream.replace(/\?after=\d+$/, "");
  var after = Number((box.dataset.stream.match(/after=(\d+)/) || [0, 0])[1]);
  var badge = document.getElementById("state");
  function connect() {
    var es = new EventSource(base + "?after=" + after);
    es.onmessage = function (e) {
      if (e.lastEventId) after = Number(e.lastEventId);
      var stick = window.innerHeight + window.scrollY >= document.body.scrollHeight - 40;
      box.insertAdjacentHTML("beforeend", e.data);
      var last = box.lastElementChild;
      if (badge && last && last.dataset.state) {
        var running = last.dataset.state === "running";
        badge.textContent = running ? "Running" : "Idle";
        badge.className = "badge " + (running ? "running" : "idle");
      }
      if (stick) window.scrollTo(0, document.body.scrollHeight);
    };
    es.onerror = function () {
      es.close();
      setTimeout(connect, 2000);
    };
  }
  connect();
  window.scrollTo(0, document.body.scrollHeight);
})();
