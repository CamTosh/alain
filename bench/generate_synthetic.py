#!/usr/bin/env python3
"""Generate a deterministic ~1M-line TypeScript repository for benchmarks.

Usage: python3 bench/generate_synthetic.py /tmp/ocell-1m [files]
"""
import os
import subprocess
import sys

files = int(sys.argv[2]) if len(sys.argv) > 2 else 1000
root = os.path.abspath(sys.argv[1] if len(sys.argv) > 1 else "/tmp/ocell-1m")
os.makedirs(os.path.join(root, "src", "shared"), exist_ok=True)
with open(os.path.join(root, "src", "shared", "cache.ts"), "w") as handle:
    handle.write(
        "export function cacheGet(key: number): number {\n"
        "  return key * 2;\n"
        "}\n"
    )

for file_index in range(files):
    path = os.path.join(root, "src", f"module_{file_index:04d}.ts")
    with open(path, "w") as handle:
        handle.write('import { cacheGet } from "./shared/cache";\n\n')
        for function_index in range(40):
            name = f"computeScore_{file_index}_{function_index}"
            handle.write(f"export function {name}(input: number): number {{\n")
            handle.write("  const cached = cacheGet(input);\n")
            handle.write("  let total = cached;\n")
            for step in range(18):
                handle.write(f"  total += {step + function_index + 1};\n")
            handle.write("  total *= 2;\n")
            handle.write("  total -= input;\n")
            handle.write("  return total;\n")
            handle.write("}\n\n")

subprocess.run(["git", "-C", root, "init", "-q", "-b", "main"], check=True)
subprocess.run(["git", "-C", root, "config", "user.email", "bench@example.test"], check=True)
subprocess.run(["git", "-C", root, "config", "user.name", "Ocell Bench"], check=True)
subprocess.run(["git", "-C", root, "config", "commit.gpgsign", "false"], check=True)
subprocess.run(["git", "-C", root, "add", "-A"], check=True)
subprocess.run(["git", "-C", root, "commit", "-q", "-m", "synthetic corpus"], check=True)
lines = 0
for dirpath, _, filenames in os.walk(os.path.join(root, "src")):
    for filename in filenames:
        with open(os.path.join(dirpath, filename), "rb") as handle:
            lines += handle.read().count(b"\n")
print(f"generated {root}: {files} modules, {lines} lines")
