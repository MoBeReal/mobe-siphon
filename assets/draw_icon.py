"""Draws the MoBe Siphon icon (needs cairocffi). Usage: python assets/draw_icon.py assets"""
import cairocffi as cairo, io, math, struct, sys
PI=math.pi
def hx(h,a=1.0): h=h.lstrip('#'); return tuple(int(h[i:i+2],16)/255 for i in (0,2,4))+(a,)
def rr(c,x,y,w,h,r):
    c.new_sub_path(); c.arc(x+w-r,y+r,r,-PI/2,0); c.arc(x+w-r,y+h-r,r,0,PI/2); c.arc(x+r,y+h-r,r,PI/2,PI); c.arc(x+r,y+r,r,PI,1.5*PI); c.close_path()
def poly(c,pts,r=0):
    n=len(pts); c.new_path()
    for i,p in enumerate(pts):
        a=pts[i-1]; b=pts[(i+1)%n]
        def tow(q):
            d=math.dist(p,q); k=min(r,d/2)/d; return p[0]+(q[0]-p[0])*k,p[1]+(q[1]-p[1])*k
        s,e=tow(a),tow(b)
        (c.line_to if i else c.move_to)(*s); c.curve_to(s[0]+(p[0]-s[0])*.6,s[1]+(p[1]-s[1])*.6,e[0]+(p[0]-e[0])*.6,e[1]+(p[1]-e[1])*.6,*e)
    c.close_path()
def grad(c,x0,y0,x1,y1,stops):
    g=cairo.LinearGradient(x0,y0,x1,y1)
    for t,col in stops: g.add_color_stop_rgba(t,*col)
    c.set_source(g)
def shadow(c,path,dx=0,dy=7,a=.2):
    for k in (1,.6): c.save(); c.translate(dx*k,dy*k); path(); c.set_source_rgba(.15,.05,.3,a*.6); c.fill(); c.restore()
def ribbon(x,y,w,h,notch): return [(x,y),(x+w,y),(x+w,y+h),(x+w/2,y+h-notch),(x,y+h)]
def white(c): c.set_source_rgba(1,1,1,1); c.fill()
def gold(c,y0,y1): grad(c,0,y0,0,y1,[(0,hx('#FFE27A')),(1,hx('#FFB03A'))]); c.fill()
INK=hx('#3A1766')
def star(c,x,y,r,col=(1,1,1,.9)):
    c.new_path(); k=.24
    for i in range(8):
        a=i*PI/4-PI/2; q=r if i%2==0 else r*k*1.3; (c.line_to if i else c.move_to)(x+q*math.cos(a),y+q*math.sin(a))
    c.close_path(); c.set_source_rgba(*col); c.fill()
def face(c,x,y,s=1,wink=False,small=False,mouth='smile',gap=20,cheeks=True):
    c.save(); c.translate(x,y); c.scale(s,s); c.set_line_cap(cairo.LINE_CAP_ROUND)
    r=9.5 if small else 8
    for sx in (-1,1):
        if wink and sx==1:
            c.new_path(); c.set_line_width(5.5); c.arc(gap,2,7,PI*1.1,PI*1.9); c.set_source_rgba(*INK); c.stroke(); continue
        c.new_path(); c.save(); c.translate(sx*gap,0); c.scale(1,1.18); c.arc(0,0,r,0,2*PI); c.restore(); c.set_source_rgba(*INK); c.fill()
        if not small: c.arc(sx*gap+2.6,-3.4,2.8,0,2*PI); c.set_source_rgba(1,1,1,1); c.fill()
    if cheeks and not small:
        for sx in (-1,1): c.new_path(); c.arc(sx*(gap+13),12,5.5,0,2*PI); c.set_source_rgba(*hx('#FF7FA0',.75)); c.fill()
    c.new_path()
    if mouth=='open': c.arc(0,9,8,0,PI); c.close_path(); c.set_source_rgba(*INK); c.fill(); c.arc(0,16.5,4,PI,2*PI); c.set_source_rgba(*hx('#FF7FA0')); c.fill()
    else: c.set_line_width(6.5 if small else 5); c.arc(0,6,8.5,PI*.12,PI*.88); c.set_source_rgba(*INK); c.stroke()
    c.restore()
def turned(c,x,y,deg,f):
    c.save(); c.translate(x,y); c.rotate(math.radians(deg)); c.translate(-x,-y); f(); c.restore()
def tile(c,small):
    g=('#2BD9C6','#2A8CFF','#5B49F0')
    m=4 if small else 8; rr(c,m,m,256-2*m,256-2*m,52 if small else 58); grad(c,0,0,256,256,[(0,hx(g[0])),(.5,hx(g[1])),(1,hx(g[2]))]); c.fill_preserve(); grad(c,0,m,0,128,[(0,(1,1,1,.2)),(1,(1,1,1,0))]); c.fill()
def playful(c,small):
    w=46; xl,xr=82,166; r=(xr-xl)/2; top=44+w/2; cy=top+r; cx=(xl+xr)/2; o=r+w/2; i=r-w/2; b=206
    def body():
        c.new_path(); c.move_to(xl-w/2,b-3); c.line_to(xl-w/2,cy); c.arc(cx,cy,o,PI,2*PI); c.line_to(xr+w/2,140); c.line_to(xr-w/2,140); c.line_to(xr-w/2,cy)
        c.arc_negative(cx,cy,i,2*PI,PI); c.line_to(xl+w/2,b-3); c.line_to(xl,b-24); c.close_path()
    shadow(c,body); body(); white(c)
    a=lambda:poly(c,[(xr-62,124),(xr+62,124),(xr,220)],15)
    shadow(c,a,0,5,.24); a(); gold(c,124,220)
    face(c,xr,150,1.0,small=small,mouth='smile' if small else 'open',gap=19)
    if not small:
        # a little file on its way through the tube
        def f():
            p=lambda:poly(c,[(xl-13,112),(xl+5,112),(xl+13,120),(xl+13,146),(xl-13,146)],4); p(); c.set_source_rgba(*hx('#7FD8FF')); c.fill()
        turned(c,xl,129,-8,f)
        c.set_line_cap(cairo.LINE_CAP_ROUND); c.set_line_width(5); c.set_source_rgba(*hx('#BFE6FF'))
        for dx in (-9,9): c.move_to(xl+dx,158); c.line_to(xl+dx,170); c.stroke()
        star(c,216,66,14); star(c,34,60,8); star(c,216,206,7)
def plain(c,small):
    w=48 if small else 42; xl,xr=(84,170) if small else (86,168); r=(xr-xl)/2; top=56+w/2; cy=top+r
    def tube(end):
        c.new_path(); c.move_to(xl,end); c.line_to(xl,cy); c.arc((xl+xr)/2,cy,r,PI,2*PI); c.line_to(xr,150)
    def body():
        # outline: outer arch, inner arch, swallowtail at the left foot
        cx=(xl+xr)/2; o=r+w/2; i=r-w/2; b=204
        c.new_path(); c.move_to(xl-w/2,b-3); c.line_to(xl-w/2,cy); c.arc(cx,cy,o,PI,2*PI); c.line_to(xr+w/2,146); c.line_to(xr-w/2,146); c.line_to(xr-w/2,cy)
        c.arc_negative(cx,cy,i,2*PI,PI); c.line_to(xl+w/2,b-3); c.line_to(xl,b-24); c.close_path(); c.set_line_join(cairo.LINE_JOIN_ROUND)
    shadow(c,body); body(); white(c)
    h=50 if small else 46
    a=lambda:poly(c,[(xr-h,138),(xr+h,138),(xr,206)],10)
    shadow(c,a,0,5,.24); a(); gold(c,138,206)
def icon(size):
    s=cairo.ImageSurface(cairo.FORMAT_ARGB32,size,size); c=cairo.Context(s); c.scale(size/256,size/256); c.set_antialias(cairo.ANTIALIAS_BEST)
    small=size<=48; tile(c,small)
    # The face would be a smudge at the tiniest sizes, so those get the plain drawing.
    (plain if size<=24 else playful)(c,small)
    return s
def png(size):
    b=io.BytesIO(); icon(size).write_to_png(b); return b.getvalue()
def write(path,data):
    with open(path,'wb') as f: f.write(data)
def ico(path):
    # An .ico file is a small directory followed by the PNG pictures.
    pics=[(z,png(z)) for z in (16,20,24,32,40,48,64,128,256)]
    at=6+16*len(pics); head=struct.pack('<HHH',0,1,len(pics))
    for z,p in pics: head+=struct.pack('<BBBBHHII',z%256,z%256,0,0,1,32,len(p),at); at+=len(p)
    write(path,head+b''.join(p for _,p in pics))
if __name__=='__main__':
    out=sys.argv[1] if len(sys.argv)>1 else '.'
    ico(f'{out}/app.ico')
    for z in (32,256): write(f'{out}/icon_{z}.png',png(z))
