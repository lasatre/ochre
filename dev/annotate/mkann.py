"""Builds a `OCHRE_DEBUG_ANNOTATE` script: protocol input events that drive the Annotate overlay
of `annotate.html` in a real window (see README.md). Coordinates are CSS pixels of a page
viewport about 560 wide; the toolbar buttons and the editor sit where the overlay puts them
there, so re-take a `shot` before changing them."""
import json,os,sys
S=os.environ.get("ANNOTATE_OUT","./")  # where {"shot": ...} steps save their PNGs
def mouse(t,x,y,mod=0,btn="left",count=1,buttons=0):
    p={"type":t,"x":x,"y":y,"modifiers":mod,"button":btn if t!="mouseMoved" else "none","clickCount":count if t!="mouseMoved" else 0}
    if t=="mouseMoved": p["buttons"]=buttons
    return {"method":"Input.dispatchMouseEvent","params":p,"wait":60}
def click(x,y,mod=0):
    return [mouse("mouseMoved",x,y,mod),mouse("mousePressed",x,y,mod),mouse("mouseReleased",x,y,mod)]
def drag(pts):
    out=[mouse("mouseMoved",*pts[0]),mouse("mousePressed",*pts[0])]
    for p in pts[1:]:
        out.append(mouse("mouseMoved",*p,buttons=1))
    out.append(mouse("mouseReleased",*pts[-1]))
    return out
def text(t): return {"method":"Input.insertText","params":{"text":t},"wait":150}
def key(k,mod=0,code=None):
    return [{"method":"Input.dispatchKeyEvent","params":{"type":"keyDown","key":k,"code":code or k,"modifiers":mod,"windowsVirtualKeyCode":13 if k=="Enter" else 0},"wait":30},
            {"method":"Input.dispatchKeyEvent","params":{"type":"keyUp","key":k,"code":code or k,"modifiers":mod,"windowsVirtualKeyCode":13 if k=="Enter" else 0},"wait":100}]
def shot(n): return {"shot":S+n,"wait":250}
def wait(ms): return {"method":"Runtime.evaluate","params":{"expression":"1"},"wait":ms}
def full():
    steps=[]
    steps+=click(110,142)
    steps+=click(140,215,8)
    steps.append(text("Make these bigger"))
    steps+=click(217,145)
    steps+=[mouse("mouseMoved",400,225),mouse("mousePressed",400,225,0,count=3),mouse("mouseReleased",400,225,count=3)]
    steps.append(text("24"))
    steps+=click(217,145)
    steps+=click(255,32)
    steps+=drag([(340,200),(370,225),(400,250)])
    steps+=click(313,32)
    steps+=drag([(60,380),(120,420),(200,390),(280,430)])
    return steps


if __name__ == "__main__":
    # full scenario: two elements (one inside a shadow root), a style change, a region, a drawing,
    # then Attach (python mkann.py attach) or Ctrl+Enter in the comment (python mkann.py send)
    steps = full()
    if sys.argv[1:] == ["send"]:
        steps += click(200, 470) + key("Enter", 2)
    else:
        steps += click(360, 470)
    steps.append(wait(3000))
    json.dump(steps, sys.stdout)
