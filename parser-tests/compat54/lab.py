"""Perch compatibility fixture audit. Standard library, no network or Office automation."""
import argparse
from collections import Counter
import json
from pathlib import Path
import re
import sys

from corpus import CHECK, METADATA, SEEDS, cases
from route import inspect



def check_fixture(case):
    fmt,result,text=inspect(case.content)
    expected='routed' if case.kind in SEEDS else case.status
    if (fmt,result)!=(case.kind,expected):
        raise ValueError(f'{case.key}: wrong synthetic routing {fmt}/{result}')
    if expected=='text':
        if case.marker not in text or CHECK not in text or METADATA in text:
            raise ValueError(f'{case.key}: marker mismatch in synthetic body')
    elif expected=='routed':
        if not all(case.content.count(token.encode('utf-16-le'))==1 for token in [case.marker,CHECK]):
            raise ValueError(f'{case.key}: fixture bytes mismatch')
    elif text:
        raise ValueError(f'{case.key}: unexpected body')
    return result


def check(sets):
    tally=Counter()
    for i in range(1,sets+1):
        for case in cases(i):
            tally[check_fixture(case)]+=1
    return dict(test='fixture-structure-only',perchTested=False,sets=sets,checks=sum(tally.values()),
                bodyChecks=tally.pop('text'),oleDispatchOnly=tally.pop('routed'),boundary=tally)


def emit(sets,target):
    # Only a freshly created subdirectory of the current working directory.
    if not re.fullmatch(r'[a-zA-Z0-9_-]{1,48}',target):
        raise ValueError('use a new folder name containing letters, digits, - or _')
    root=Path.cwd()/target
    root.mkdir(exist_ok=False)
    counts=Counter()
    with (root/'expected.jsonl').open('x',encoding='utf-8',newline='\n') as out:
        for i in range(1,sets+1):
            for c in cases(i):
                check_fixture(c)
                dst=root/'docs'/c.relative
                dst.parent.mkdir(exist_ok=True,parents=True)
                with dst.open('xb') as f:f.write(c.content)
                counts[c.status]+=1
                out.write(json.dumps(c.expectation(),ensure_ascii=False,sort_keys=True)+'\n')
    return dict(test='fixtures-written',perchTested=False,sets=sets,files=sum(counts.values()),byStatus=counts)


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    sub=parser.add_subparsers(required=True,dest='mode')
    for name in ('check','emit'):
        p=sub.add_parser(name)
        p.add_argument('--sets',type=int,default=1)
        if name=='emit':p.add_argument('target')
    a=parser.parse_args()
    limit=2000 if a.mode=='check' else 50
    if not 1<=a.sets<=limit:parser.error(f'--sets must be 1..{limit}')
    try:
        if a.mode=='check':result=check(a.sets)
        else:result=emit(a.sets,a.target)
    except (OSError,ValueError,RecursionError) as err:
        # Do not echo a path or the observed values.
        print(json.dumps({'test':a.mode,'error':type(err).__name__,'ok':False}));return 2
    print(json.dumps(result,sort_keys=True))
    return 0


if __name__=='__main__':sys.exit(main())
