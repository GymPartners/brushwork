"""Contact sheet: photo | painting | 100% crop at the focus-ish centre, one row per test photo."""
import sys, os, glob
from PIL import Image, ImageDraw
out = sys.argv[1]
rows = []
for p in sorted(glob.glob(os.path.expanduser('~/brushwork/testset/photos/*.jpg'))):
    n = os.path.basename(p)[:-4]
    q = os.path.join(out, n + '.jpg')
    if not os.path.exists(q):
        continue
    ph = Image.open(p).convert('RGB'); pa = Image.open(q).convert('RGB')
    H = 420
    a = ph.resize((int(ph.width * H / ph.height), H)); b = pa.resize((int(pa.width * H / pa.height), H))
    cx, cy = pa.width // 2, pa.height // 2
    c = pa.crop((cx - H // 2, cy - H // 2, cx + H // 2, cy + H // 2))
    row = Image.new('RGB', (a.width + b.width + c.width + 40, H + 30), (24, 24, 24))
    row.paste(a, (0, 30)); row.paste(b, (a.width + 20, 30)); row.paste(c, (a.width + b.width + 40, 30))
    ImageDraw.Draw(row).text((6, 8), n + '   photo | painting | 100% crop', fill=(230, 230, 230))
    rows.append(row)
W = max(r.width for r in rows); sheet = Image.new('RGB', (W, sum(r.height for r in rows)), (24, 24, 24))
y = 0
for r in rows:
    sheet.paste(r, (0, y)); y += r.height
sheet.save(os.path.join(out, 'sheet.jpg'), quality=88)
print('sheet', sheet.size)
