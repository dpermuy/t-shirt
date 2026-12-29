// Draws the tour in the README and the clips on the website. It needs the app's fonts.
//
//     tour                    every frame of the tour, as raw RGBA on standard output
//     tour clip FROM TO       only the window, at twice the size, between two times
//     tour FOLDER TIME...     single frames as PNG files
//
// `docs/readme/media.sh` makes all of them.
import AppKit
let isClip = CommandLine.arguments.dropFirst().first == "clip"
let W = 960.0, H = 600.0, SCALE = isClip ? 2.0 : 1.25, FPS = isClip ? 30.0 : 25.0
struct C { var r, g, b: Double
  init(_ r: Double, _ g: Double, _ b: Double) { self.r = r; self.g = g; self.b = b }
  init(_ h: Int) { self.init(Double(h >> 16 & 255)/255, Double(h >> 8 & 255)/255, Double(h & 255)/255) }
  func mix(_ o: C, _ p: Double) -> C { C(r+(o.r-r)*p, g+(o.g-g)*p, b+(o.b-b)*p) }
  func ns(_ a: Double = 1) -> NSColor { NSColor(srgbRed: r, green: g, blue: b, alpha: max(0, min(1, a))) }
  var lum: Double { func l(_ v: Double) -> Double { v <= 0.04045 ? v/12.92 : pow((v+0.055)/1.055, 2.4) }
    return 0.2126*l(r)+0.7152*l(g)+0.0722*l(b) }
  func contrast(_ o: C) -> Double { (max(lum, o.lum)+0.05)/(min(lum, o.lum)+0.05) }
  func legible(_ on: C, _ want: Double) -> C {
    if contrast(on) >= want { return self }
    let k = C(0,0,0), w = C(1,1,1), t = k.contrast(on) > w.contrast(on) ? k : w
    for s in 1...100 { let c = mix(t, Double(s)/100); if c.contrast(on) >= want { return c } }
    return t }
}
struct Theme { var bg, fg, ac, text, acText, acLine, side: C
  init(_ b: Int, _ f: Int, _ a: Int, _ sd: Int? = nil) { bg = C(b); ac = C(a); text = C(f).legible(bg, 4.8); fg = text; acText = ac.legible(bg, 4.8); acLine = ac.legible(bg, 3); side = sd.map { C($0) } ?? bg.mix(text, 0.035) }
  func mix(_ o: Theme, _ p: Double) -> Theme { var t = self
    t.bg = bg.mix(o.bg,p); t.fg = fg.mix(o.fg,p); t.ac = ac.mix(o.ac,p); t.text = text.mix(o.text,p); t.acText = acText.mix(o.acText,p); t.acLine = acLine.mix(o.acLine,p); t.side = side.mix(o.side,p); return t }
}
let THEMES: [(String, Theme)] = [("Default",Theme(0x1e1e1e,0xf2f2f2,0x9956a3,0x282828)),("Warm Clay",Theme(0x442f29,0xe7e0de,0x7ebab5)),("Academic",Theme(0x0400A6,0xF5BE41,0xFFFFFF)),("Red and Pink",Theme(0xCC2B1D,0xF4B9C1,0xFFFFFF)),("Green",Theme(0x4AA43C,0x000000,0xCC2B1D)),("UPS",Theme(0x734214,0xF2A93B,0xFFFFFF)),("Johanna",Theme(0xD6FEFD,0x4956E9,0x3246C1)),("Robbie",Theme(0x4AA43C,0xF5BE41,0xCC2B1D)),("Iris",Theme(0xDE34BC,0x1411E8,0xF7F753)),("Fiona",Theme(0x353D30,0x9EADCF,0xD74528)),("Will",Theme(0xBE2B20,0x171712,0x86AC35)),("Jennie",Theme(0x000000,0xFFFFFF,0xCE3160)),("Michael",Theme(0xFFFFFF,0x0400A6,0xCC2B1D)),("Peter",Theme(0x5CC9A5,0xD32DDF,0xFFFF7F)),("Violette",Theme(0x000000,0xCC2B1D,0x00007A)),("Calloway",Theme(0x4983C9,0xCC2B1D,0xF5BE41)),("Donut",Theme(0xFFFFFF,0xED7138,0x5F3A1F)),("Cameron",Theme(0xEFEAD8,0xF6C543,0x000000)),("Dakota",Theme(0x18013C,0xB9FD4F,0x000000)),("Caroline",Theme(0x80271B,0xD0CCDB,0xF4EDF0)),("Blake",Theme(0x6A4F3A,0x8EFC5B,0xEB489E))]

func out(_ x: Double) -> Double { 1 - pow(1 - min(1, max(0, x)), 4) }
func sway(_ x: Double) -> Double { let v = min(1, max(0, x)); return v < 0.5 ? 4*v*v*v : 1 - pow(-2*v+2, 3)/2 }
func lerp(_ a: Double, _ b: Double, _ p: Double) -> Double { a+(b-a)*p }
var t = 0.0
func ramp(_ at: Double, _ d: Double = 0.45) -> Double { out((t-at)/d) }
func span(_ a: Double, _ b: Double, _ i: Double = 0.4, _ o: Double = 0.3) -> Double { ramp(a, i) * (1 - sway((t-b)/o)) }

func R(_ x: Double, _ y: Double, _ w: Double, _ h: Double) -> NSRect { NSRect(x: x, y: y, width: w, height: h) }
func box(_ r: NSRect, _ rad: Double, _ c: NSColor) { c.setFill(); NSBezierPath(roundedRect: r, xRadius: min(rad, r.height/2, r.width/2), yRadius: min(rad, r.height/2, r.width/2)).fill() }
func stroke(_ r: NSRect, _ rad: Double, _ c: NSColor, _ w: Double = 1) { c.setStroke(); let p = NSBezierPath(roundedRect: r.insetBy(dx: w/2, dy: w/2), xRadius: max(0, rad-w/2), yRadius: max(0, rad-w/2)); p.lineWidth = w; p.stroke() }
func display(_ s: Double, _ w: String = "Medium") -> NSFont { NSFont(name: "ABCArealSemiMono-\(w)", size: s)! }
func mono(_ s: Double, _ w: String = "Medium") -> NSFont { NSFont(name: "ABCArealMono-\(w)", size: s)! }
func site(_ s: Double, _ w: NSFont.Weight = .regular) -> NSFont { .systemFont(ofSize: s, weight: w) }
func serif(_ s: Double) -> NSFont { NSFont(name: "Georgia", size: s)! }
@discardableResult func text(_ s: String, _ x: Double, _ y: Double, _ f: NSFont, _ c: NSColor, width: Double? = nil, line: Double = 0, right: Bool = false) -> Double {
  let p = NSMutableParagraphStyle(); p.lineSpacing = line
  if width == nil { p.lineBreakMode = .byClipping }
  let a = NSAttributedString(string: s, attributes: [.font: f, .foregroundColor: c, .paragraphStyle: p])
  let size = a.boundingRect(with: NSSize(width: width ?? 2000, height: 2000), options: [.usesLineFragmentOrigin])
  a.draw(with: R(right ? x - size.width : x, y, width ?? size.width + 4, size.height + 4), options: [.usesLineFragmentOrigin])
  return width == nil ? size.width : size.height }
func measure(_ s: String, _ f: NSFont) -> Double { NSAttributedString(string: s, attributes: [.font: f]).size().width }
func symbol(_ n: String, _ cx: Double, _ cy: Double, _ s: Double, _ c: NSColor, _ w: NSFont.Weight = .regular) {
  let conf = NSImage.SymbolConfiguration(pointSize: s, weight: w).applying(.init(paletteColors: [c.withAlphaComponent(1)]))
  guard let i = NSImage(systemSymbolName: n, accessibilityDescription: nil)?.withSymbolConfiguration(conf) else { fatalError(n) }
  i.draw(in: R(cx-i.size.width/2, cy-i.size.height/2, i.size.width, i.size.height), from: .zero, operation: .sourceOver, fraction: c.alphaComponent, respectFlipped: true, hints: nil) }
func group(_ alpha: Double, _ clip: (NSRect, Double)? = nil, _ f: () -> Void) {
  if alpha <= 0.002 { return }
  let g = NSGraphicsContext.current!.cgContext; g.saveGState()
  if let (r, rad) = clip { g.addPath(CGPath(roundedRect: r, cornerWidth: min(rad, r.width/2), cornerHeight: min(rad, r.height/2), transform: nil)); g.clip() }
  if alpha < 0.998 { g.setAlpha(alpha); g.beginTransparencyLayer(auxiliaryInfo: nil) }
  f()
  if alpha < 0.998 { g.endTransparencyLayer() }
  g.restoreGState() }
func shadow(_ r: NSRect, _ rad: Double, _ a: Double, _ blur: Double, _ dy: Double) {
  let g = NSGraphicsContext.current!.cgContext; g.saveGState()
  let p = CGMutablePath(); p.addRect(r.insetBy(dx: -100, dy: -100)); p.addPath(CGPath(roundedRect: r, cornerWidth: rad, cornerHeight: rad, transform: nil)); g.addPath(p); g.clip(using: .evenOdd)
  g.setShadow(offset: CGSize(width: 0, height: -dy*SCALE), blur: blur*SCALE, color: NSColor.black.withAlphaComponent(a).cgColor)
  box(r, rad, .black); g.restoreGState() }

// The scenes
let SCENES: [(Double, String, String)] = [
  (0.0, "Pages grow\ninto Tees.", "Every page is a Tee: a row in the sidebar that stays until you close it. Group them into projects."),
  (4.2, "Links become\nsub-Tees.", "A link opens beneath the page it came from, so you always know how you got there."),
  (8.8, "Fold, focus,\ntake notes.", "Notes sit among your pages. Fold a branch away when you are done with it."),
  (13.6, "Press ⌘L,\ngo anywhere.", "Tuck the sidebar away. The address field drops in when you need it."),
  (18.6, "Highlight it.\nIt's copied.", "Select text on a page or in a note, and it is on your clipboard."),
  (22.8, "Private\nby default.", "Ads and trackers are blocked. Passwords stay encrypted on your Mac."),
  (28.0, "Full screen,\nall page.", "The page takes the whole screen. The sidebar waits at the left edge."),
  (34.0, "On all\nyour Macs.", "Sync Tees, bookmarks, passwords and themes. They are encrypted before they leave your Mac."),
  (39.8, "Make it\nyours.", "Twenty themes, or your own three colors. Let the desktop show through.")]
let END = 48.2
func sceneAt(_ t: Double) -> Int { SCENES.lastIndex { $0.0 <= t } ?? 0 }

// Themes over time
let themeCuts: [(Double, Int)] = [(0,0),(40.9,1),(41.7,18),(42.5,17),(43.3,2),(44.1,6),(44.9,19),(47.3,0)]
func themeNow() -> Theme { var cur = THEMES[0].1
  for (at, i) in themeCuts where t >= at { cur = cur.mix(THEMES[i].1, sway((t-at)/0.35)) }
  return cur }
func themeIndex() -> Int { themeCuts.last { $0.0 <= t }!.1 }

// The rows of the sidebar
struct Row { let id: String, depth: Int, icon: String, title: String, at: Double, children: Double, folds: [String] }
let ROWS: [Row] = [
  Row(id:"trip",depth:0,icon:"",title:"Lisbon trip",at:0.5,children:1.0,folds:[]),
  Row(id:"lisbon",depth:1,icon:"globe",title:"Lisbon",at:1.0,children:5.7,folds:[]),
  Row(id:"belem",depth:2,icon:"globe",title:"Belém Tower",at:5.7,children:7.4,folds:["lisbon"]),
  Row(id:"alfama",depth:3,icon:"globe",title:"Alfama",at:7.4,children:99,folds:["lisbon"]),
  Row(id:"trams",depth:1,icon:"globe",title:"Tram 28",at:17.3,children:99,folds:[]),
  Row(id:"hotel",depth:1,icon:"globe",title:"Hotels",at:1.5,children:99,folds:[]),
  Row(id:"note",depth:1,icon:"doc.text",title:"Packing list",at:9.4,children:99,folds:[]),
  Row(id:"reading",depth:0,icon:"",title:"Reading",at:2.0,children:2.5,folds:[]),
  Row(id:"rust",depth:1,icon:"globe",title:"The Rust Book",at:2.5,children:99,folds:[])]
let CLEAR = END - 0.55
func folded(_ id: String) -> Double { id == "lisbon" ? ramp(12.5) - ramp(28.2) : 0 }
func presence(_ r: Row) -> Double { ramp(r.at) * r.folds.reduce(1) { $0 * (1 - folded($1)) } }
let SELECT: [(Double, String)] = [(3.0,"lisbon"),(5.9,"belem"),(7.6,"alfama"),(9.6,"note"),(17.4,"trams"),(23.0,"hotel"),(28.2,"lisbon"),(40.1,"note")]
func top(_ id: String, _ rowH: Double) -> Double { var y = 0.0; for (i, r) in ROWS.enumerated() { let p = presence(r); if r.depth == 0 && i > 0 { y += p*PROJECT_GAP }; if r.id == id { return y }; y += p*rowH }; return y }
let PROJECT_GAP = 8.0

// The window
let HOME = R(414, 100, 498, 430)
let full: () -> Double = { sway((t-29.5)/0.75) - sway((t-32.9)/0.7) }
let rail: () -> Double = { out((t-14.0)/0.55) - out((t-18.7)/0.55) }
func windowRect() -> NSRect { let p = full(); return R(lerp(HOME.minX,0,p), lerp(HOME.minY,0,p), lerp(HOME.width,W,p), lerp(HOME.height,H,p)) }
let SIDE = 168.0, RAIL = 38.0

func drawSidebar(_ r: NSRect, _ th: Theme, rail k: Double, lights: Double) {
  // Top buttons
  let y0 = r.minY + 15
  if lights > 0 { for (i, c) in [0xff5f57, 0xfebc2e, 0x28c840].enumerated() { box(R(r.minX+11+Double(i)*13.5, y0-4, 8.5, 8.5), 5, C(c).ns(lights)) } }
  let bx = r.minX + SIDE
  for (i, s) in ["sidebar.left", "plus"].enumerated() { symbol(s, lerp(bx-17-Double(i)*19, r.minX+66+Double(i)*18, k), y0, 9.5, th.text.ns(0.75)) }
  let rowH = 25.0, start = r.minY + 34
  // The selected row
  let hits = SELECT.filter { $0.0 <= t }
  if let cur = hits.last { let prev = hits.count > 1 ? hits[hits.count-2] : cur
    let y = start + lerp(top(prev.1,rowH), top(cur.1,rowH), out((t-cur.0)/0.4))
    box(R(r.minX+6, y+1, lerp(SIDE-12, RAIL-10, k), rowH-2), 5.5, th.ac.ns(0.3*ramp(hits[0].0, 0.35))) }
  drawRows(r, th, rail: k, start: start, rowH: rowH, width: SIDE, scale: 1, presence: presence)
  if pulse() > 0 { symbol("shield.lefthalf.filled", r.minX+17, r.maxY-15, 10.5, th.acLine.ns(pulse())) }
  symbol("arrow.down.circle", lerp(r.minX+SIDE-37, r.minX+19, k), lerp(r.maxY-15, r.maxY-36, k), 10.5, th.text.ns(0.7))
  symbol("clock", lerp(r.minX+SIDE-17, r.minX+19, k), r.maxY-15, 10.5, th.text.ns(0.7))
}
/// The rows, with lines from each Tee to the Tees that were opened from it.
func drawRows(_ r: NSRect, _ th: Theme, rail k: Double, start: Double, rowH: Double, width: Double, scale z: Double, presence: (Row) -> Double) {
  var y = start, tops: [Double] = [], open: [Int: (x: Double, y: Double, a: Double)] = [:]
  for (i, row) in ROWS.enumerated() { let p = presence(row); if row.depth == 0 && i > 0 { y += p*PROJECT_GAP*z }; tops.append(y); y += p*rowH }
  for (i, row) in ROWS.enumerated() { let p = presence(row); if p < 0.01 { continue }
    let ind = Double(max(0, row.depth-1))*11*z, cx = r.minX+16*z+ind, cy = tops[i] - (1-p)*8 + rowH/2, a = p*p
    let kids = ramp(row.children, 0.3), f = folded(row.id), isProject = row.depth == 0
    if row.depth > 1, let from = open[row.depth-1], k < 0.95 {
      let l = NSBezierPath(); l.move(to: NSPoint(x: from.x, y: from.y+9*z)); l.line(to: NSPoint(x: from.x, y: cy-5*z))
      l.curve(to: NSPoint(x: from.x+5*z, y: cy), controlPoint1: NSPoint(x: from.x, y: cy-2*z), controlPoint2: NSPoint(x: from.x+2*z, y: cy))
      l.line(to: NSPoint(x: lerp(cx+7*z, cx-5.5*z, kids), y: cy)); l.lineWidth = 1
      th.side.mix(th.text, 0.26).ns(a*(1-k)).setStroke(); l.stroke() }
    open[row.depth] = (cx, cy, a)
    group(a) {
      if k < 0.95 && kids > 0.02 { let g = NSGraphicsContext.current!.cgContext; g.saveGState(); g.translateBy(x: cx, y: cy); g.rotate(by: -f * .pi/2)
        symbol("chevron.down", 0, 0, 7*z, th.text.ns(0.7*(1-k)*kids), .semibold); g.restoreGState() }
      if isProject {
        if k > 0.05 { box(R(r.minX+13, cy-0.5, 12, 1), 0, th.text.ns(0.7*k)) }
        if k < 0.95 { text(row.title, r.minX+25*z, cy-7*z, mono(10.5*z,"Bold"), th.text.ns(0.85*(1-k))) }
      } else {
        symbol(row.icon, lerp(cx+14*z, r.minX+19, k), cy, 10.5*z, th.text.ns(0.85))
        if k < 0.95 { group(1, (R(r.minX, cy-rowH/2, lerp(width-8, 30, k), rowH), 0)) { text(row.title, cx+26*z, cy-7.5*z, mono(11.5*z), th.text.ns(1-k)) }
          if f > 0.02 { text("2", r.minX+width-15, cy-7, mono(10.5), th.text.ns(0.7*f*(1-k)), right: true) } } } } } }
func pulse() -> Double { max(0, span(24.0, 25.0, 0.3, 0.4)) }

// The pages
let INK = C(0x24211f), PAPER = C(0xfbfaf7), LINK = C(0x2f6fde)
func bars(_ x: Double, _ y: Double, _ w: Double, _ n: Int, _ last: Double = 0.6) { for i in 0..<n { box(R(x, y+Double(i)*13, w*(i == n-1 ? last : [1,0.94,0.98,0.9][i%4]), 5), 2.5, INK.ns(0.13)) } }
func poly(_ p: [(Double, Double)], _ c: Int) { let b = NSBezierPath(); b.move(to: NSPoint(x: p[0].0, y: p[0].1)); for q in p.dropFirst() { b.line(to: NSPoint(x: q.0, y: q.1)) }; b.close(); C(c).ns().setFill(); b.fill() }
func picture(_ r: NSRect, _ kind: Int) { group(1, (r, 7)) {
  let (x, y, w, h) = (r.minX, r.minY, r.width, r.height)
  box(r, 0, C([0xf6b27a, 0x9fd0e6, 0xf3c9b0, 0xbfe0ea][kind]).ns())
  switch kind {
  case 0: // The city at sunset
    box(R(x+w*0.68, y+h*0.2, h*0.34, h*0.34), 99, C(0xfde3b0).ns())
    poly([(x,y+h*0.62),(x+w*0.25,y+h*0.42),(x+w*0.5,y+h*0.6),(x+w*0.78,y+h*0.46),(x+w,y+h*0.6),(x+w,y+h),(x,y+h)], 0xd9805f)
    for i in 0..<Int(w/24)+1 { let hx = x+Double(i)*24, hh = h*(0.3+0.12*Double((i*7)%4)/3)
      box(R(hx, y+h-hh, 23, hh), 0, C([0xfff3e2,0xf7d9b8,0xffe9cf,0xf2c6a0][i%4]).ns()); poly([(hx-1,y+h-hh),(hx+11.5,y+h-hh-9),(hx+24,y+h-hh)], 0xb6472f)
      box(R(hx+5, y+h-hh+8, 4, 6), 0, C(0x7a4b3c).ns()); box(R(hx+14, y+h-hh+8, 4, 6), 0, C(0x7a4b3c).ns()) }
  case 1: // Belém Tower
    box(R(x, y+h*0.78, w, h*0.3), 0, C(0x3f86a8).ns())
    let c = x+w*0.5
    box(R(c-46, y+h*0.6, 92, h*0.24), 2, C(0xe9dcc3).ns()); box(R(c-22, y+h*0.2, 44, h*0.5), 1, C(0xf5ead4).ns())
    for i in 0..<4 { box(R(c-24+Double(i)*13, y+h*0.13, 8, h*0.1), 0, C(0xf5ead4).ns()) }
    for i in 0..<7 { box(R(c-46+Double(i)*14, y+h*0.54, 8, h*0.08), 0, C(0xe9dcc3).ns()) }
    box(R(c-5, y+h*0.34, 10, h*0.14), 5, C(0x8b7355).ns()); for i in [-32.0,-4,24] { box(R(c+i, y+h*0.68, 8, h*0.08), 4, C(0x8b7355).ns()) }
  case 2: // Alfama's stairs
    box(R(x, y, w*0.34, h), 0, C(0xf7ecd9).ns()); box(R(x+w*0.68, y, w*0.32, h), 0, C(0xe58f6a).ns())
    for i in 0..<6 { box(R(x+w*0.34-Double(5-i)*3, y+h*(0.46+Double(i)*0.095), w*0.34+Double(5-i)*0+Double(i)*6, h*0.1), 0, C(i%2==0 ? 0xcbb79b : 0xdac8ae).ns()) }
    for i in 0..<2 { box(R(x+w*0.08+Double(i)*w*0.13, y+h*0.24, 14, 22), 2, C(0x3f86a8).ns()); box(R(x+w*0.75+Double(i)*w*0.12, y+h*0.24, 14, 22), 2, C(0xfff3e2).ns()) }
  default: // Tram 28
    box(R(x, y+h*0.8, w, h*0.2), 0, C(0x8a8f94).ns()); box(R(x, y+h*0.88, w, 2), 0, C(0x5b6166).ns())
    let tx = x+w*0.5-62, ty = y+h*0.24, b = h*0.56
    box(R(x, ty-12, w, 1.2), 0, C(0x5b6166).ns()); box(R(tx+60, ty-11, 2, 12), 0, C(0x5b6166).ns())
    box(R(tx, ty, 124, b), 8, C(0xf4c430).ns()); box(R(tx+4, ty+4, 116, b*0.12), 3, C(0xfff7dc).ns())
    for i in 0..<5 { box(R(tx+9+Double(i)*22, ty+b*0.25, 17, b*0.32), 2, C(0x375a6b).ns()) }
    box(R(tx, ty+b*0.68, 124, b*0.1), 0, C(0xfff7dc).ns()); text("28", tx+55, ty+b*0.76-1, site(9,.heavy), INK.ns())
    for i in [24.0, 90] { box(R(tx+i, ty+b-6, 13, 13), 7, C(0x33383c).ns()) } } } }
let QUOTE = "Tram 28 climbs from Graça to Estrela."
var spots: [String: NSPoint] = [:]
func drawPage(_ id: String, _ card: NSRect, _ th: Theme, _ op: Double) {
  let (x0, y0) = (card.minX, card.minY), pad = 26.0
  let w = min(card.width - 2*pad, 560), x = x0 + (card.width - w)/2
  func paper() { box(card, 0, PAPER.ns()) }
  switch id {
  case "start":
    text("t-shirt", x, y0+92, display(32), th.fg.ns()); text("Search or enter address", x, y0+146, display(11.5,"Regular"), th.text.ns(0.66)); box(R(x, y0+167, w, 1.2), 0, th.acLine.ns())
  case "lisbon", "belem", "alfama":
    paper(); let k = ["lisbon":0,"belem":1,"alfama":2][id]!, ph = lerp(118, 215, full())
    text(["Lisbon","Belém Tower","Alfama"][k], x, y0+22, serif(25), INK.ns())
    picture(R(x, y0+64, w, ph), k); let y = y0+64+ph+20
    bars(x, y, w, 3, 0.35); let ln = ["Belém Tower","Alfama","Miradouros"][k], lx = x+w*0.35+10
    let lw = text(ln, lx, y+20.5, site(12.5,.medium), LINK.ns()); box(R(lx, y+36, lw, 1), 0, LINK.ns()); spots[id] = NSPoint(x: lx+lw*0.6, y: y+30)
    box(R(lx+lw+9, y+26, max(0, w*0.9-(lx-x)-lw-9), 5), 2.5, INK.ns(0.13)); bars(x, y+48, w, 4)
    group(full()) { bars(x, y+118, w, 5, 0.45); bars(x, y+200, w, 3, 0.7) }
  case "trams":
    paper(); text("Tram 28", x, y0+22, serif(25), INK.ns()); picture(R(x, y0+64, w, 118), 3); let y = y0+206, f = site(13.5,.medium)
    let sel = sway((t-19.8)/0.75) * (1 - ramp(23.0, 0.2)); let qw = measure(QUOTE, f)
    if sel > 0 { box(R(x-1, y-1, (qw+2)*sel, 19), 2, C(0xb5d5ff).ns()) }
    text(QUOTE, x, y, f, INK.ns()); spots["q0"] = NSPoint(x: x+2, y: y+10); spots["q1"] = NSPoint(x: x+qw, y: y+10)
    bars(x, y+32, w, 6)
  case "hotel":
    paper(); text("Hotels", x, y0+22, serif(25), INK.ns())
    let gone = sway((t-24.2)/0.6); var y = y0+62.0
    func ad(_ h: Double, _ c: Int) { let hh = h*(1-gone); if hh > 1 { group(1-gone) { box(R(x, y, w, hh), 6, C(c).ns()); if hh > 26 { text("AD", x+10, y+hh/2-8, site(12,.heavy), NSColor.white); box(R(x+42, y+hh/2-3, w*0.45, 6), 3, NSColor.white.withAlphaComponent(0.7)); box(R(x+w-62, y+hh/2-9, 50, 18), 9, .white) } } }; y += hh + 14*(1-gone) }
    ad(48, 0xe4572e)
    let ph = 74.0; for i in 0..<3 { let cw = (w-20)/3; let cx = x+Double(i)*(cw+10); picture(R(cx, y, cw, ph), [0,2,1][i]); box(R(cx, y+ph+8, cw*0.7, 5), 2.5, INK.ns(0.28)); box(R(cx, y+ph+19, cw*0.45, 5), 2.5, INK.ns(0.13)) }
    y += ph+42; ad(48, 0x7b4fd0)
    text("Sign in", x, y, serif(16), INK.ns()); y += 28
    let filled = ramp(26.5, 0.25), focus = ramp(25.4, 0.2)
    for (i, s) in ["Email", "Password"].enumerated() { let fy = y+Double(i)*36; box(R(x, fy, w, 28), 6, .white); stroke(R(x, fy, w, 28), 6, i == 0 && focus > 0 ? INK.mix(LINK, focus).ns(0.2+0.6*focus) : INK.ns(0.2), i == 0 ? 1+0.6*focus : 1)
      text(s, x+11, fy+6.5, site(11.5), INK.ns(0.45*(1-filled))); text(i == 0 ? "ines@example.com" : "••••••••••", x+11, fy+6.5, site(11.5), INK.ns(filled)) }
    spots["email"] = NSPoint(x: x+w*0.45, y: y+15)
    let pop = span(25.7, 26.4, 0.3, 0.2)
    group(pop) { let r = R(x, y+33-(1-pop)*6, w*0.72, 42); shadow(r, 8, 0.25, 10, 3); box(r, 8, th.bg.ns()); symbol("key.fill", r.minX+19, r.midY, 11, th.acText.ns()); text("ines@example.com", r.minX+36, r.minY+6, mono(11), th.text.ns()); text("Fill with Touch ID", r.minX+36, r.minY+22, mono(9.5,"Regular"), th.text.ns(0.7)); spots["fill"] = NSPoint(x: r.minX+r.width*0.8, y: y+33+22) }
  case "sync":
    let q = R(x0+16, y0+50, card.width-32, 152); box(card, 0, th.bg.ns())
    text("Settings", x0+18, y0+17, display(17,"Bold"), th.fg.ns())
    box(q, 9, th.bg.mix(th.text, 0.04).ns()); stroke(q, 9, th.text.ns(0.16))
    text("ines@example.com", q.minX+13, q.minY+10, mono(11), th.text.ns())
    let on = ramp(36.3, 0.3); text("Choose what to sync", q.minX+13, q.minY+26, mono(9.5,"Regular"), th.text.ns(0.7*(1-on))); text("Synced just now", q.minX+13, q.minY+26, mono(9.5,"Regular"), th.text.ns(0.7*on))
    for (i, s) in ["Tees","Bookmarks","Passwords","Themes","Settings"].enumerated() { let yy = q.minY+48+Double(i)*19.5, v = ramp(35.05+Double(i)*0.2, 0.25), b = R(q.minX+13, yy, 12, 12)
      box(b, 3.5, th.bg.mix(th.text, 0.1+0.16*v).ns()); if v > 0 { symbol("checkmark", b.midX, b.midY, 7.5, th.text.ns(v), .bold) }
      text(s, b.maxX+9, yy-1, mono(10.5), th.text.ns()) }
  default: // The note
    let nx = x0+34
    text("Packing list", nx, y0+34, display(22,"Bold"), th.fg.ns())
    let items = ["Rain jacket","Plug adapter","Good shoes","Tram tickets"]
    for (i, s) in items.enumerated() { let at = 10.2+Double(i)*0.5, y = y0+78+Double(i)*27, n = Int(max(0, min(Double(s.count), (t-at)/0.4*Double(s.count))).rounded())
      if t < at { continue }
      let done = i < 2 ? ramp(40.7+Double(i)*0.3, 0.3) : 0
      stroke(R(nx, y+1, 14, 14), 4, th.text.ns(0.5*(1-done)), 1.2); if done > 0 { box(R(nx, y+1, 14, 14), 4, th.acLine.ns(done)); symbol("checkmark", nx+7, y+8, 8, th.bg.ns(done), .bold) }
      let sw = text(String(s.prefix(n)), nx+24, y, mono(12.5,"Regular"), th.text.ns(1-0.35*done))
      if t < at+0.5 && t < 12.3 { box(R(nx+25+(n == 0 ? 0 : sw), y, 1.5, 16), 0, th.acLine.ns()) } } } }
let PAGES: [(Double, String)] = [(0,"start"),(3.1,"lisbon"),(6.0,"belem"),(7.7,"alfama"),(9.7,"note"),(17.4,"trams"),(23.1,"hotel"),(28.3,"lisbon"),(34.5,"sync"),(40.2,"note")]

func drawWindow(_ th: Theme) {
  let r = windowRect(), f = full(), k = rail(), op = 1 - 0.5*glass()
  let rad = 13*(1-f), appear = ramp(0.05, 0.6)
  group(appear * (1 - sway((t-CLEAR)/0.45))) {
    if f < 1 { shadow(r, rad, 0.34*(1-f), 26, 9) }
    group(1, (r, rad)) {
      if glass() > 0.001 { desktop(HOME.insetBy(dx: -40, dy: -40), 1) }
      box(r, 0, th.side.ns(op))
      let side = lerp(lerp(SIDE, RAIL, k), 0, f), gap = 5*(1-f), topGap = lerp(gap, 30*(1-f), k)
      if f < 0.999 { group(1, (R(r.minX, r.minY, max(side, 100*k), r.height), 0)) { group(1-f) { drawSidebar(r, th, rail: k, lights: 1-f) } } }
      let card = R(r.minX+side, r.minY+topGap, r.width-side-gap, r.height-topGap-gap), cr = 9*(1-f)
      group(1, (card, cr)) {
        if glass() < 0.001 { box(card, 0, th.bg.ns()) }
        let hits = PAGES.filter { $0.0 <= t }; let cur = hits.last!, p = sway((t-cur.0)/0.3)
        if p < 1 && hits.count > 1 { drawPage(hits[hits.count-2].1, card, th, op); group(p) { if cur.1 == "note" { box(card, 0, th.bg.ns()) }; drawPage(cur.1, card, th, op) } } else { drawPage(cur.1, card, th, op) } }
      stroke(card, cr, th.text.ns(0.22*(1-f)))
      // The copied note
      let to = span(20.7, 22.2, 0.3, 0.3)
      group(to) { let tw = 162.0, q = R(card.midX-tw/2, card.maxY-46+(1-to)*8, tw, 28); shadow(q, 14, 0.3, 12, 4); box(q, 14, th.bg.ns()); stroke(q, 14, th.text.ns(0.22)); symbol("doc.on.doc", q.minX+17, q.midY, 10.5, th.acLine.ns()); text("Copied to clipboard", q.minX+30, q.midY-7, mono(10), th.text.ns()) }
      // The address field
      let bar = span(15.1, 17.2, 0.4, 0.25)
      group(bar) { let q = R(r.midX-150, r.minY+12-(1-bar)*16, 300, 38)
        let list = span(15.95, 17.1, 0.3, 0.2), l = R(q.minX, q.maxY+6, 300, 62)
        group(list) { shadow(l, 10, 0.35, 16, 6); box(l, 10, th.bg.ns()); stroke(l, 10, th.text.ns(0.22)); box(R(l.minX+5, l.minY+5, 290, 26), 6, th.ac.ns(0.3))
          for (i, s) in ["Tram 28 in Lisbon","Tram map"].enumerated() { symbol("globe", l.minX+21, l.minY+18+Double(i)*26, 10.5, th.text.ns()); text(s, l.minX+36, l.minY+10.5+Double(i)*26, mono(11.5), th.text.ns()) } }
        shadow(q, 12, 0.35, 18, 6); box(q, 12, th.bg.ns()); stroke(q, 12, th.text.ns(0.22)); symbol("magnifyingglass", q.minX+20, q.midY, 12, th.text.ns(0.66))
        let word = "tram 28", n = Int(max(0, min(7, (t-15.5)/0.8*7)))
        if n == 0 { text("Search or enter address", q.minX+37, q.midY-8.5, mono(12.5,"Regular"), th.text.ns(0.45)) }
        let tw = n > 0 ? text(String(word.prefix(n)), q.minX+37, q.midY-8.5, mono(12.5), th.text.ns()) : 0; box(R(q.minX+38+tw, q.midY-8, 1.5, 16), 0, th.acLine.ns()) }
      // The floating sidebar of full screen
      let fl = span(31.0, 32.35, 0.5, 0.4)
      if f > 0.99 && fl > 0.001 { let q = R(lerp(-SIDE-50, 9, fl), 9, SIDE, H-18); shadow(q, 13, 0.4, 24, 6); box(q, 13, th.side.ns()); stroke(q, 13, th.text.ns(0.15)); group(1, (q, 13)) { drawSidebar(q, th, rail: 0, lights: 0) } }
    }
    if f < 1 { stroke(r, rad, th.text.ns(0.16*(1-f))) } } }
/// Another Mac, where the same Tees arrive.
func drawOtherMac(_ th: Theme) { let v = span(36.4, 39.5, 0.55, 0.25); if v < 0.005 { return }
  let r = R(HOME.maxX-276, HOME.maxY-212+(1-v)*40, 262, 198), side = 142.0
  group(v) { shadow(r, 11, 0.5, 26, 9); group(1, (r, 11)) { box(r, 0, th.side.ns())
      for (i, c) in [0xff5f57, 0xfebc2e, 0x28c840].enumerated() { box(R(r.minX+10+Double(i)*11, r.minY+9, 7, 7), 4, C(c).ns()) }
      drawRows(r, th, rail: 0, start: r.minY+24, rowH: 18, width: side, scale: 0.8) { row in ramp(37.0+0.13*Double(ROWS.firstIndex { $0.id == row.id }!), 0.4) }
      let card = R(r.minX+side, r.minY+4, r.width-side-4, r.height-8); box(card, 7, th.bg.ns()); stroke(card, 7, th.text.ns(0.18))
      group(ramp(37.0)) { text("Lisbon trip", card.minX+12, card.minY+22, display(12.5,"Bold"), th.fg.ns()); text("4 Tees", card.minX+12, card.minY+40, display(8.5,"Regular"), th.text.ns(0.7))
        for i in 0..<2 { let q = R(card.minX+12, card.minY+60+Double(i)*60, card.width-24, 52); picture(q, i) } } }
    stroke(r, 11, th.text.ns(0.2)) } }
func glass() -> Double { sway((t-45.5)/0.5) - sway((t-47.0)/0.35) }
func desktop(_ r: NSRect, _ a: Double) { group(a, (r, 0)) { // What is behind the window, out of focus
  NSGradient(colors: [C(0xf2a65a).ns(), C(0xc2557f).ns(), C(0x5a6fd8).ns()])!.draw(in: r, angle: 35) } }

func wallpaper(_ r: NSRect) { let (x, y, w, h) = (r.minX, r.minY, r.width, r.height)
  box(r, 0, C(0xf2a65a).ns()); poly([(x,y+h*0.3),(x+w*0.3,y),(x+w,y),(x+w,y+h),(x,y+h)], 0xe07f62)
  poly([(x,y+h*0.72),(x+w*0.75,y),(x+w,y),(x+w,y+h),(x,y+h)], 0xc2557f); poly([(x+w*0.12,y+h),(x+w,y+h*0.2),(x+w,y+h)], 0x8a60b0); poly([(x+w*0.55,y+h),(x+w,y+h*0.6),(x+w,y+h)], 0x5a6fd8) }

// The pointer
let POINTER: [(Double, Double, () -> NSPoint, Double)] = [ // from, until, where, click
  (4.7,5.9,{ spots["lisbon"] ?? .zero },5.5),(6.4,7.6,{ spots["belem"] ?? .zero },7.2),
  (11.9,12.9,{ NSPoint(x: HOME.minX+26.5, y: HOME.minY+34+top("lisbon",25)+12.5) },12.4),
  (13.6,14.4,{ NSPoint(x: HOME.minX+SIDE-17, y: HOME.minY+15) },13.95),
  (19.2,21.0,{ let a = spots["q0"] ?? .zero, b = spots["q1"] ?? .zero, p = sway((t-19.8)/0.75); return NSPoint(x: lerp(a.x,b.x,p), y: a.y) },99),
  (24.9,25.8,{ spots["email"] ?? .zero },25.4),(25.85,26.8,{ spots["fill"] ?? .zero },26.35),
  (28.7,29.7,{ NSPoint(x: HOME.minX+42.3, y: HOME.minY+15) },29.4),
  (30.5,32.2,{ NSPoint(x: lerp(240, 3, sway((t-30.5)/0.45)), y: 250) },99)]
func drawPointer() { for (a, b, at, click) in POINTER { let v = span(a, b, 0.35, 0.25); if v < 0.01 { continue }
  let p = at(), drift = (1-ramp(a, 0.5))*22, x = p.x+drift*0.6, y = p.y+drift
  let c = (t-click)/0.4; if c > 0 && c < 1 { stroke(R(p.x-16*c, p.y-16*c, 32*c, 32*c), 16*c, themeNow().acLine.ns(1-c), 2) }
  let s = 1 - 0.14*max(0, 1-abs(t-click)/0.12)
  group(v) { let g = NSGraphicsContext.current!.cgContext; g.saveGState(); g.translateBy(x: x, y: y); g.scaleBy(x: s, y: s)
    let q = NSBezierPath(); q.move(to: .zero); for (u, w) in [(0.0,17.0),(4.0,13.4),(6.8,19.4),(9.6,18.1),(6.9,12.3),(12.2,12.0)] { q.line(to: NSPoint(x: u, y: w)) }; q.close(); q.lineJoinStyle = .round
    NSColor.white.setStroke(); q.lineWidth = 2.6; q.stroke(); NSColor.black.setFill(); q.fill(); g.restoreGState() } } }

func keycap(_ s: String, _ x: Double, _ y: Double, _ th: Theme, _ down: Double) -> Double { let w = max(32, measure(s, display(14))+20)
  box(R(x, y+3, w, 32), 7, th.text.ns(0.25)); box(R(x, y+down*3, w, 32), 7, th.bg.mix(th.text, 0.12+0.12*down).ns()); stroke(R(x, y+down*3, w, 32), 7, th.text.ns(0.3)); text(s, x+(w-measure(s, display(14)))/2, y+7+down*3, display(14), th.text.ns()); return w }
func drawWords(_ th: Theme) {
  text("t-shirt", 48, 28, display(15), th.fg.ns()); let n = sceneAt(t)
  text(String(format: "%02d / %02d", n+1, SCENES.count), W-48, 30, display(12,"Regular"), th.text.ns(0.7), right: true)
  let count = SCENES.count, bw = (W-96-Double(count-1)*6)/Double(count)
  for i in 0..<count { let x = 48+Double(i)*(bw+6), a = SCENES[i].0, b = i < count-1 ? SCENES[i+1].0 : END
    box(R(x, 60, bw, 2.5), 1, th.text.ns(0.22)); let p = max(0, min(1, (t-a)/(b-a))); if p > 0 { box(R(x, 60, bw*p, 2.5), 1, th.acLine.ns(1 - sway((t-CLEAR)/0.45))) } }
  for (i, s) in SCENES.enumerated() { let e = i < count-1 ? SCENES[i+1].0 : END; let v = span(s.0+0.1, e-0.3, 0.5, 0.25); if v < 0.005 { continue }
    func up(_ d: Double) -> (Double, Double) { let p = ramp(s.0+0.1+d, 0.6); return (p, (1-p)*14) }
    let o = 1 - sway((t-(e-0.3))/0.25), top = i == count-1 ? 118.0 : 158.0
    var (p, dy) = up(0); group(p*o) { text(String(format: "%02d", i+1), 48, top+dy, display(13), th.acText.ns()) }
    (p, dy) = up(0.06); group(p*o) { text(s.1, 46, top+30+dy, display(38), th.fg.ns(), width: 360, line: 1) }
    (p, dy) = up(0.14); group(p*o) { text(s.2, 48, top+146+dy, display(14,"Regular"), th.text.ns(0.78), width: 318, line: 5) }
    if i == 3 { (p, dy) = up(0.3); group(p*o) { let d = max(0, 1-abs(t-14.95)/0.16); let w = keycap("⌘", 48, top+238+dy, th, d); _ = keycap("L", 48+w+8, top+238+dy, th, d) } }
    if i == count-1 { drawThemes(th, top+230, o, s.0+0.3) } } }
func drawThemes(_ th: Theme, _ y: Double, _ o: Double, _ at: Double) { let cw = 40.0, ch = 34.0, gx = 7.3, gy = 11.0
  func spot(_ i: Int) -> NSRect { R(48+Double(i%7)*(cw+gx), y+Double(i/7)*(ch+gy), cw, ch) }
  for (i, (_, c)) in THEMES.enumerated() { let p = ramp(at+Double(i)*0.02, 0.45); group(p*o) { let r = spot(i).offsetBy(dx: 0, dy: (1-p)*10)
    box(r, 6, c.side.ns()); stroke(r, 6, th.text.ns(0.25)); let side = 13.0, k = R(r.minX+side, r.minY+3, cw-side-3, ch-6); box(k, 4, c.bg.ns()); stroke(k, 4, c.text.ns(0.3))
    for j in 0..<3 { box(R(r.minX+3.5, r.minY+8+Double(j)*6, [7,5,6][j], 2.2), 1.2, (j == 1 ? c.acLine : c.text).ns()) }
    box(R(k.minX+4, k.minY+7, 11, 3.2), 1.7, c.fg.ns()); box(R(k.minX+4, k.minY+14, 16, 1.4), 0, c.acLine.ns()) } }
  let cuts = themeCuts.filter { $0.0 <= t }; let c = cuts.last!, q = cuts.count > 1 ? cuts[cuts.count-2] : c, m = sway((t-c.0)/0.3), a = spot(q.1), b = spot(c.1)
  group(ramp(at+0.4)*o) { stroke(R(lerp(a.minX,b.minX,m)-3.5, lerp(a.minY,b.minY,m)-3.5, cw+7, ch+7), 9, th.acLine.ns(), 2)
    let sy = y+3*(ch+gy)+12; text("Transparency", 48, sy, display(11.5,"Regular"), th.text.ns(0.78)); let v = glass(), tx = 160.0, tw = 160.0
    box(R(tx, sy+7, tw, 3), 1.5, th.text.ns(0.25)); box(R(tx, sy+7, tw*v*0.83, 3), 1.5, th.acLine.ns()); box(R(tx+tw*v*0.83-6, sy+2.5, 12, 12), 6, th.fg.ns()); text("\(Int((v*50).rounded()))%", W, sy, display(11.5,"Regular"), .clear); text("\(Int((v*50).rounded()))%", 372, sy, display(11.5,"Regular"), th.text.ns(0.78), right: true) } }

let SHOWN = isClip ? HOME : R(0, 0, W, H)
let pw = Int(SHOWN.width*SCALE), ph = Int(SHOWN.height*SCALE)
let ctx = CGContext(data: nil, width: pw, height: ph, bitsPerComponent: 8, bytesPerRow: pw*4, space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
ctx.translateBy(x: 0, y: Double(ph)); ctx.scaleBy(x: SCALE, y: -SCALE); ctx.translateBy(x: -SHOWN.minX, y: -SHOWN.minY)
NSGraphicsContext.current = NSGraphicsContext(cgContext: ctx, flipped: true)
func frame(_ at: Double) { t = at; let th = themeNow(); box(R(0,0,W,H), 0, th.bg.ns()); if isClip { box(HOME, 0, th.side.ns()) } else { drawWords(th) }; if glass() > 0.001 { let g = glass(); group(g, (HOME.insetBy(dx: -26, dy: -26), 22)) { wallpaper(HOME.insetBy(dx: -26, dy: -26)) } }; drawWindow(th); drawOtherMac(th); drawPointer() }
let args = CommandLine.arguments
func write() { FileHandle.standardOutput.write(Data(bytes: ctx.data!, count: pw*ph*4)) }
if isClip { let a = Double(args[2])!, b = Double(args[3])!; for i in 0..<Int((b-a)*FPS) { autoreleasepool { frame(a+Double(i)/FPS); write() } } }
else if args.count > 2 { for a in args[2...] { autoreleasepool { let at = Double(a)!; frame(at); try! NSBitmapImageRep(cgImage: ctx.makeImage()!).representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: "\(args[1])/f\(a).png")) } } }
else { for i in 0..<Int(END*FPS) { autoreleasepool { frame(Double(i)/FPS); write() } } }
