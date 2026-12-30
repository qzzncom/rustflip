// Build-time vector artwork and native macOS toolbar glyphs. No runtime Swift dependency.
import AppKit
let fm = FileManager.default
let root = URL(fileURLWithPath: "assets", isDirectory: true)
let icons = root.appendingPathComponent("ui")
try fm.createDirectory(at: icons, withIntermediateDirectories: true)
func paint(_ url: URL, _ w: Int, _ h: Int, _ draw: (CGContext)->Void) throws {
    let b = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide:w, pixelsHigh:h, bitsPerSample:8, samplesPerPixel:4, hasAlpha:true, isPlanar:false, colorSpaceName:.deviceRGB, bytesPerRow:0, bitsPerPixel:0)!
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: b)
    let c = NSGraphicsContext.current!.cgContext
    c.clear(CGRect(x:0,y:0,width:w,height:h))
    draw(c)
    NSGraphicsContext.restoreGraphicsState()
    try b.representation(using:.png, properties:[:])!.write(to:url)
}
let symbols = ["printer", "photo", "folder", "folder.badge.plus", "chevron.left", "chevron.right", "minus", "plus", "arrow.up.left.and.arrow.down.right", "film", "crop", "slider.horizontal.3", "square.and.arrow.up", "xmark", "link", "arrow.counterclockwise", "arrow.clockwise", "folder.badge.gearshape", "plus.magnifyingglass", "minus.magnifyingglass", "exclamationmark.triangle", "eye", "play.fill", "pause.fill", "trash", "gearshape", "info.circle", "repeat", "play.rectangle", "clock"]
for name in symbols {
    guard let img = NSImage(systemSymbolName:name, accessibilityDescription:nil)?.withSymbolConfiguration(.init(pointSize:48, weight:.medium)) else { print("No icon: \(name)"); continue }
    try paint(icons.appendingPathComponent(name+".png"), 72,72) { _ in
        let s = 72.0/max(img.size.width,img.size.height)
        let w = img.size.width*s, h = img.size.height*s
        img.draw(in:NSRect(x:(72-w)/2, y:(72-h)/2, width:w, height:h))
        NSColor.white.setFill()
        NSRect(x:0,y:0,width:72,height:72).fill(using:.sourceIn)
    }
}
func ink(_ hex:Int)->CGColor {
    CGColor(srgbRed:CGFloat(hex>>16)/255, green:CGFloat(hex>>8&255)/255,blue:CGFloat(hex&255)/255,alpha:1)
}
func gradient(_ c:CGContext, _ rect:CGRect, _ colors:[Int]) {
    c.drawLinearGradient(CGGradient(colorsSpace:CGColorSpace(name:CGColorSpace.sRGB)!, colors:colors.map(ink) as CFArray, locations:nil)!, start:CGPoint(x:rect.midX,y:rect.minY), end:CGPoint(x:rect.midX,y:rect.maxY), options: [.drawsBeforeStartLocation, .drawsAfterEndLocation])
}
func rounded(_ r:CGRect,_ n:CGFloat)->CGPath {
    CGPath(roundedRect:r,cornerWidth:n,cornerHeight:n,transform:nil)
}
func scene(_ c:CGContext,_ i:Int) {
    let palette = [
        [0xffe1a7,0xff9366,0xe86570,0xfcb658,0xd85664,0x8e4374,0x473659],
        [0xf4dfff,0xb0a4ff,0x7583fa,0x8884f4,0x6059ac,0x453994,0x262463],
        [0xffefd4,0x8ce6e1,0x2897d6,0x60c9bd,0x18949c,0x126c7b,0x123e5b]
    ][i]
    gradient(c,CGRect(x:0,y:80,width:420,height:240),Array(palette.prefix(3)))
    c.setFillColor(ink(i==2 ? 0xfff0bc : 0xfff2ce))
    c.fillEllipse(in:CGRect(x:i==0 ? 76:254,y:161,width:91,height:91))
    func ridge(_ coords:[CGFloat],_ color:Int) {
        c.beginPath(); c.move(to:.zero)
        for k in stride(from:0,to:coords.count,by:2) {c.addLine(to:CGPoint(x:coords[k],y:coords[k+1]))}
        c.addLine(to:CGPoint(x:420,y:0)); c.closePath()
        c.setFillColor(ink(color)); c.fillPath()
    }
    ridge([0,98,60,165,124,103,206,191,311,121,373,161,420,119],palette[3])
    ridge([0,131,123,227,220,132,286,113,420,179],palette[4])
    ridge([0,69,118,124,175,98,244,93,358,155,420,164],palette[5])
    c.setFillColor(ink(i==2 ? 0x91e3e4 : 0xffe2bc));c.fill(CGRect(x:0,y:0,width:420,height:77))
    ridge([0,143,48,127,103,85,164,68,218,58,171,43,271,20,306,0,420,0],palette[6])
    ridge([0,0,311,0,373,23,299,40,348,60,420,116],palette[5])
    c.setFillColor(CGColor(gray:1,alpha:0.65))
    for k in 0..<4 {c.fill(CGRect(x:250-k*4,y:67-k*9,width:30+k*6,height:3))}
}
func card(_ c:CGContext,_ i:Int,_ x:CGFloat,_ y:CGFloat,_ angle:CGFloat,_ scale:CGFloat) {
    c.saveGState(); c.translateBy(x:x,y:y); c.rotate(by:angle); c.scaleBy(x:scale,y:scale)
    c.translateBy(x:-210,y:-160)
    c.saveGState()
    c.setShadow(offset:CGSize(width:0,height:-13), blur:25, color:CGColor(gray:0,alpha:0.3))
    c.addPath(rounded(CGRect(x:-14,y:-14,width:448,height:348),35))
    c.setFillColor(ink(0xf4f7fc)); c.fillPath()
    c.restoreGState()
    c.addPath(rounded(CGRect(x:0,y:0,width:420,height:320),23)); c.clip()
    scene(c,i); c.restoreGState()
}
try paint(root.appendingPathComponent("welcome.png"),1120,620) { c in
    card(c,0,323,312,0.21,1.04);card(c,1,797,312,-0.21,1.04);card(c,2,560,316,0,1.27)
}
let dir = root.appendingPathComponent("Kantu.iconset")
try fm.createDirectory(at:dir,withIntermediateDirectories:true)
for size in [16,32,128,256,512] {
    for scale in [1,2] {
        let n = size*scale
        let path = "icon_\(size)x\(size)"+(scale==2 ? "@2x" : "")+".png"
        try paint(dir.appendingPathComponent(path),n,n) { c in
            c.scaleBy(x:CGFloat(n)/1024,y:CGFloat(n)/1024)
            let base = CGRect(x:100,y:100,width:824,height:824)
            c.saveGState(); c.setShadow(offset:CGSize(width:0,height:-13),blur:22,color:CGColor(gray:0,alpha:0.28)); c.addPath(rounded(base,184)); c.setFillColor(ink(0x1567be));c.fillPath(); c.restoreGState()
            c.addPath(rounded(base,184)); c.clip()
            gradient(c,base,[0x0d427c,0x1579b2,0x5adee1])
            card(c,0,477,546,0.21,1.28)
            card(c,2,546,477,-0.11,1.28)
        }
    }
}
