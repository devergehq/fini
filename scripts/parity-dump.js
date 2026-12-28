// Pencil MCP `execute` script (docs/design/PARITY.md): dumps every node of the
// gated frames with absolute bounds and text styles. Run it on
// file:///Users/<you>/Documents/email-client.pen, save its printed output to a
// file, then: python3 scripts/parity-manifest.py --import <that file>
// Add a frame by adding "<slug>": "<pen node id>" below.
const frames = {
  "window-unified-inbox-light": "vojRS",
  "window-unified-inbox-dark": "KgU6L",
  "window-thread-reading-light": "j9gvwy",
  "window-thread-reading-dark": "H8FuH",
  "settings-accounts": "ysfUV",
  "compose-new-message-light": "FBFUO",
  "compose-new-message-dark": "GqY3W",
  "compose-reply-inline": "HmJgX",
  "reader-invite-cards-light": "bLLF7",
  "reader-invite-cards-dark": "ql1Zk",
  "calendar-consent-light": "ZD0Mx",
  "calendar-consent-dark": "Bwu8P",
  "settings-calendar-light": "MF8le",
  "settings-calendar-dark": "U5FGPY",
  "calendar-agenda-light": "vxcnP",
  "calendar-agenda-dark": "BMz2z",
  "calendar-states-light": "RnLv6",
  "calendar-states-dark": "Oq1wu",
  "calendar-event-detail-light": "yrlad",
  "calendar-event-detail-dark": "v6DuBS",
  "calendar-week-light": "WIvoh",
  "calendar-week-dark": "nTUf9",
  "calendar-month-light": "wH715",
  "calendar-month-dark": "N2TfK",
  "calendar-week-month-states-light": "YYOLy",
  "calendar-week-month-states-dark": "OJUke",
  "calendar-event-from-week-light": "P46I2",
  "calendar-event-from-week-dark": "i0SAzE",
  "calendar-agenda-past-day-light": "n4u0ko",
  "calendar-agenda-past-day-dark": "bgX2v",
};
for (const [slug, id] of Object.entries(frames)) {
  const rows = [];
  const paths = new Map();
  const hid = new Set();
  Get(id, (n, c) => {
    let x = 0, y = 0, k = c;
    while (k && k.depth > 0) { x += k.bounds.x; y += k.bounds.y; k = k.parentCtx; }
    const pp = c.parentCtx ? paths.get(c.parentCtx) : "";
    const sib = c.parentCtx ? (c.parentCtx.node.children || []).filter(s => s.name === n.name) : [n];
    const nm = sib.length > 1 ? `${n.name}[${sib.indexOf(sib.find(s => s.id === n.id))}]` : n.name;
    const p = pp ? pp + " / " + nm : nm;
    paths.set(c, p);
    const r = { path: p, name: n.name, type: n.type, depth: c.depth, x: +x.toFixed(1), y: +y.toFixed(1), w: +c.bounds.width.toFixed(1), h: +c.bounds.height.toFixed(1) };
    if (n.enabled === false || n.visible === false || (c.parentCtx && hid.has(c.parentCtx))) { r.hidden = true; hid.add(c); }
    if (n.type === "text") { r.fontSize = n.fontSize; r.fontWeight = n.fontWeight || "normal"; r.fill = n.fill; r.fontFamily = n.fontFamily; r.content = (n.content || "").slice(0, 60); }
    else if (n.fill && typeof n.fill === "string") r.fill = n.fill;
    rows.push(r);
  });
  Print("@@FRAME " + slug + " " + id + " " + rows.length);
  Print(JSON.stringify(rows));
}
Print("@@VARIABLES");
Print(JSON.stringify(GetVariables()));
