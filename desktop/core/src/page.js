// Signs the person in in a window with the web UI of an engine. It runs before the scripts of the page, each time the page is loaded,
// and once more when the person opens the engine again and the window is still there (`is_there`). `engine` is the address of the
// engine, and `session` is null when there is none: then the page asks for the password.
(function (engine, session, is_there) {
  "use strict";
  try {
    if (window.location.origin !== engine) return;
    window.opentagDesktop = true;
    if (!session) return;
    var tab = window.sessionStorage;
    var given = JSON.parse(tab.getItem("opentag.given") || "[]");
    var now = tab.getItem("opentag.session");
    // Each session once: one that has ended does not come back when the page is loaded again. And one that the person has made
    // in this window stays: it may be that of somebody else.
    if (given.indexOf(session) >= 0 || now && given.indexOf(now) < 0) return;
    tab.setItem("opentag.given", JSON.stringify(given.concat(session)));
    tab.setItem("opentag.session", session);
    // The web UI goes on with a new session by itself where the old one has ended, but not from its login page.
    if (is_there && !now) window.location.reload();
  } catch (e) { /* without a storage the page asks for the password */ }
})
