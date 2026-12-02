#!/usr/bin/env python3
"""Inline the sample photo into src.html -> dist/brushwork.html"""
import base64, pathlib
here = pathlib.Path(__file__).parent
b64 = base64.b64encode((here / 'sample.jpg').read_bytes()).decode()
html = (here / 'src.html').read_text().replace('%%SAMPLE%%', 'data:image/jpeg;base64,' + b64)
(here / 'dist').mkdir(exist_ok=True)
(here / 'dist' / 'brushwork.html').write_text(html)
# standalone page (server + local test) with a full document skeleton
page = ('<!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1,viewport-fit=cover"></head><body>' + html + '</body></html>')
(here / 'dist' / 'test.html').write_text(page)
(here.parent / 'site' / 'v1').mkdir(parents=True, exist_ok=True)
(here.parent / 'site' / 'v1' / 'index.html').write_text(page)
print('ok', len(html))
