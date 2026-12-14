"""Draws the MoBe File Manager icon. Usage: python draw_icon.py <output folder>"""
import cairocffi as cairo, math, sys

def rrect(c, x, y, w, h, r):
    c.new_sub_path()
    c.arc(x+w-r, y+r, r, -math.pi/2, 0)
    c.arc(x+w-r, y+h-r, r, 0, math.pi/2)
    c.arc(x+r, y+h-r, r, math.pi/2, math.pi)
    c.arc(x+r, y+r, r, math.pi, 1.5*math.pi)
    c.close_path()

def hexc(h, a=1.0):
    h=h.lstrip('#'); return tuple(int(h[i:i+2],16)/255 for i in (0,2,4))+(a,)

def star(c, x, y, r, col):
    """A 4-point sparkle."""
    c.save(); c.translate(x, y)
    pts = [(0, -r), (r*0.22, -r*0.22), (r, 0), (r*0.22, r*0.22), (0, r), (-r*0.22, r*0.22), (-r, 0), (-r*0.22, -r*0.22)]
    c.move_to(*pts[0])
    for p in pts[1:]:
        c.line_to(*p)
    c.close_path(); c.set_source_rgba(*col); c.fill(); c.restore()

def card(c, cx, cy, ang, band, small):
    w, h = 54, 66
    c.save(); c.translate(cx, cy); c.rotate(math.radians(ang))
    # shadow
    rrect(c, -w/2+3, -h/2+5, w, h, 9); c.set_source_rgba(0.15,0.05,0.3,0.28); c.fill()
    rrect(c, -w/2, -h/2, w, h, 9); c.set_source_rgba(*hexc('#FFFFFF')); c.fill()
    # coloured top band
    c.save(); rrect(c, -w/2, -h/2, w, h, 9); c.clip()
    c.rectangle(-w/2, -h/2, w, 20); c.set_source_rgba(*hexc(band)); c.fill(); c.restore()
    if not small:
        c.set_line_width(5); c.set_line_cap(cairo.LINE_CAP_ROUND)
        c.set_source_rgba(*hexc('#C9C3E6'))
        for yy, ww in ((-0, 30), (12, 22)):
            c.move_to(-w/2+10, yy+4); c.line_to(-w/2+10+ww, yy+4); c.stroke()
    c.restore()

def draw(size, small=False):
    s = cairo.ImageSurface(cairo.FORMAT_ARGB32, size, size)
    c = cairo.Context(s); c.scale(size/256, size/256)
    c.set_antialias(cairo.ANTIALIAS_BEST)
    m = 4 if small else 8
    # background
    rrect(c, m, m, 256-2*m, 256-2*m, 58 if not small else 50)
    g = cairo.LinearGradient(0, 0, 256, 256)
    g.add_color_stop_rgba(0, *hexc('#4F7CFF')); g.add_color_stop_rgba(0.5, *hexc('#A64DFF')); g.add_color_stop_rgba(1, *hexc('#FF5C9D'))
    c.set_source(g); c.fill_preserve()
    hl = cairo.LinearGradient(0, m, 0, 128)
    hl.add_color_stop_rgba(0, 1,1,1,0.22); hl.add_color_stop_rgba(1, 1,1,1,0)
    c.set_source(hl); c.fill()

    if not small:
        # motion streaks behind the flying files
        c.set_line_cap(cairo.LINE_CAP_ROUND)
        for x, y0, y1, w in ((62, 14, 30, 6), (128, 8, 18, 6), (196, 16, 32, 6), (96, 22, 34, 4), (162, 20, 30, 4)):
            c.set_line_width(w); c.set_source_rgba(1,1,1,0.55); c.move_to(x, y0); c.line_to(x, y1); c.stroke()

    # folder back + tab
    c.save()
    c.move_to(40, 112); c.line_to(40, 214)
    c.line_to(216, 214); c.line_to(216, 120); c.line_to(122, 120); c.line_to(108, 102); c.line_to(52, 102)
    c.curve_to(45, 102, 40, 106, 40, 112); c.close_path()
    c.set_source_rgba(*hexc('#F59E0B')); c.fill(); c.restore()

    # flying files, half in the folder
    if small:
        card(c, 96, 96, -14, '#22D3EE', True)
        card(c, 160, 92, 14, '#FB7185', True)
    else:
        card(c, 82, 86, -18, '#22D3EE', False)
        card(c, 130, 66, 4, '#A3E635', False)
        card(c, 178, 90, 18, '#FB7185', False)

    # folder front (slightly open / skewed)
    c.move_to(30, 140); c.line_to(226, 140); c.line_to(214, 214); c.line_to(42, 214); c.close_path()
    fg = cairo.LinearGradient(0, 140, 0, 214)
    fg.add_color_stop_rgba(0, *hexc('#FFE066')); fg.add_color_stop_rgba(1, *hexc('#FFC21A'))
    c.set_source(fg); c.fill()
    # rounded-ish bottom: soften with a darker bottom edge
    c.set_line_width(5); c.set_source_rgba(*hexc('#E08E00')); c.move_to(44, 212); c.line_to(212, 212); c.stroke()

    # happy face on the folder
    c.set_source_rgba(*hexc('#3B1D5E'))
    ey = 168; r = 9 if not small else 12
    c.arc(104, ey, r, 0, 2*math.pi); c.fill(); c.arc(152, ey, r, 0, 2*math.pi); c.fill()
    if not small:
        c.set_source_rgba(1,1,1,1); c.arc(107, ey-3, 3, 0, 2*math.pi); c.fill(); c.arc(155, ey-3, 3, 0, 2*math.pi); c.fill()
    c.set_source_rgba(*hexc('#3B1D5E')); c.set_line_width(7 if not small else 10); c.set_line_cap(cairo.LINE_CAP_ROUND)
    c.arc(128, 180, 16, math.radians(25), math.radians(155)); c.stroke()
    if not small:
        c.set_source_rgba(*hexc('#FF7AA8', 0.7)); c.arc(84, 186, 8, 0, 2*math.pi); c.fill(); c.arc(172, 186, 8, 0, 2*math.pi); c.fill()
        # sparkles
        star(c, 222, 52, 16, hexc('#FFF4B8'))
        star(c, 34, 60, 10, hexc('#FFFFFF', 0.9))
        star(c, 230, 100, 8, hexc('#FFFFFF', 0.8))
    return s

out = sys.argv[1]
from PIL import Image
import io
imgs = {}
for sz in (256, 128, 64, 48, 32, 24, 16):
    surf = draw(sz, small=(sz <= 32))
    buf = io.BytesIO(); surf.write_to_png(buf); buf.seek(0)
    imgs[sz] = Image.open(buf).convert('RGBA'); imgs[sz].load()
    imgs[sz].save(f'{out}/icon_{sz}.png')
imgs[256].save(f'{out}/app.ico', sizes=[(s, s) for s in (256, 128, 64, 48, 32, 24, 16)], append_images=[imgs[s] for s in (128,64,48,32,24,16)])
# preview sheet on light and dark backgrounds
sheet = Image.new('RGBA', (700, 560), (240,240,240,255))
x=10
for sz in (256,128,64,48,32,24,16):
    sheet.alpha_composite(imgs[sz], (x, 10)); sheet.alpha_composite(imgs[sz], (x, 290 - 10))
    x += sz + 10 if sz>=64 else sz+20
dark = Image.new('RGBA', (700, 280), (32,32,32,255)); sheet.paste(dark, (0, 280))
x=10
for sz in (256,128,64,48,32,24,16):
    sheet.alpha_composite(imgs[sz], (x, 290)); x += sz + 10 if sz>=64 else sz+20
sheet.save(f'{out}/preview.png')
