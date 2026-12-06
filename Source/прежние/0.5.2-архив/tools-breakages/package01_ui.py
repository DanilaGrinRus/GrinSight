"""Run one UI regression at a time in a disposable checkout."""

import os
from pathlib import Path
import re
import subprocess


ROOT = Path(__file__).resolve().parents[1] / 'ui' / 'app'


def run(cases):
    problems = 0
    env = dict(os.environ, CARGO_INCREMENTAL='1')
    for path, test, name, original, change in cases:
        target = ROOT / path
        backup = target.read_bytes()
        source = target.read_text(encoding='utf-8')
        if source.count(original) != 1:
            print(f'NOT APPLIED {name}', flush=True)
            problems += 1
            continue
        try:
            target.write_text(source.replace(original, change, 1), encoding='utf-8', newline='\n')
            command = ['cargo', 'test', '--release', '--offline', '--locked', '--all-features',
                       '--config', 'profile.release.package.fly-ui.opt-level=0',
                       '--lib', test, '--', '--exact']
            result = subprocess.run(command, cwd=ROOT, env=env, capture_output=True, text=True,
                                    encoding='utf-8', errors='replace', timeout=1800)
        finally:
            target.write_bytes(backup)
        detected = re.search(rf'^test {re.escape(test)} \.\.\. FAILED$', result.stdout, re.MULTILINE)
        if result.returncode and detected:
            print(f'caught {name}', flush=True)
        else:
            print(f'MISSED OR COULD NOT RUN {name}', flush=True)
            print((result.stdout + result.stderr)[-3500:], flush=True)
            problems += 1
    print(f'breakages: {len(cases)}, problems: {problems}', flush=True)
    return int(bool(problems))
