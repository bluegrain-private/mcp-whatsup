#!/usr/bin/env python3
import argparse,json,shutil
from pathlib import Path
from urllib.parse import urlparse
parser=argparse.ArgumentParser();parser.add_argument('--url',required=True);parser.add_argument('--output',type=Path,required=True);args=parser.parse_args()
url=args.url.rstrip('/');p=urlparse(url)
assert p.scheme=='https' and p.hostname and not p.username and not p.password and not p.query and not p.fragment and p.path in ['', '/'], 'supply the HTTPS deployment origin'
root=Path(__file__).resolve().parents[1]/'plugin';args.output.mkdir(parents=True,exist_ok=True)
for name in ['plugin.json','mcp.json']:
    data=(root/name).read_text().replace('https://whatsup.example.com',url)
    json.loads(data);(args.output/name).write_text(data)
print('Plugin files rendered. Register the private MCP plugin in ChatGPT before claiming hosted-client verification.')
