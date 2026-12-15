#!/usr/bin/env python3
"""生成 native 版内嵌字体子集（全部使用圆体、无粗体：Regular 正文 + Light 标题）。

产物（提交到仓库，主题代码用 include_bytes! 内嵌）：
  native/assets/fonts/ChillRoundGothic-Regular.subset.ttf   (正文，wght 400)
  native/assets/fonts/ChillRoundGothic-Light.subset.ttf     (标题/按钮，wght 300，更细)
  native/assets/fonts/NotoSansSymbols2.subset.ttf           (▾ ▴ ✕ ⏻ 等少量符号)

依赖：
  pip install fonttools

来源字体（均为 SIL OFL 1.1，可随程序内嵌分发）：
  - 寒蝉圆黑体 Chill Round Gothic Regular / Light（基于思源黑体圆角化，TrueType glyf）：
    https://raw.githubusercontent.com/Warren2060/ChillRoundGothic/main/ttf/ChillRoundGothic_Regular.ttf
    https://raw.githubusercontent.com/Warren2060/ChillRoundGothic/main/ttf/ChillRoundGothic_Light.ttf
      → 放到 native/tools/ChillRoundGothic_Regular.ttf 与 native/tools/ChillRoundGothic_Light.ttf
  - Noto Sans Symbols 2：
    https://github.com/google/fonts/raw/main/ofl/notosanssymbols2/NotoSansSymbols2-Regular.ttf
      → 放到 native/tools/NotoSansSymbols2-Regular.ttf

用法（在仓库根目录执行）：
  python native/tools/gen_fonts.py            # 重新生成全部子集
  python native/tools/gen_fonts.py --big5     # 额外纳入 Big5 一级常用繁体字
"""
import argparse
import glob
import os
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)                     # native/
OUT = os.path.join(ROOT, "assets", "fonts")
SRC = os.path.join(ROOT, "src")

ROUND_CANDIDATES = [
    os.path.join(HERE, "ChillRoundGothic_Regular.ttf"),
    "C:/Windows/Fonts/ChillRoundGothic_Regular.ttf",
]
ROUND_LIGHT_CANDIDATES = [
    os.path.join(HERE, "ChillRoundGothic_Light.ttf"),
    "C:/Windows/Fonts/ChillRoundGothic_Light.ttf",
]
SYMBOLS_CANDIDATES = [
    os.path.join(HERE, "NotoSansSymbols2-Regular.ttf"),
    "C:/Windows/Fonts/NotoSansSymbols2-Regular.ttf",
]

# Noto Sans SC 覆盖不全、交给 Noto Sans Symbols 2 的符号；后面几个是 egui 内置可能用到的箭头
SYMBOLS = "⏻▴▾✕⏷⏵⏶⏴⏸⏹⏺▸◂▶◀▲▼●○■□◆◇★☆⚠✓✔⇩←↑→↓·×"


def find_first(paths):
    for p in paths:
        if os.path.isfile(p):
            return p
    return None


def build_charset(include_big5: bool) -> str:
    """源码里出现的全部可打印字符 + 可打印 ASCII + Latin-1 + GB2312 全集（+ 可选 Big5 一级字）。"""
    chars = set(chr(i) for i in range(0x20, 0x7F))
    chars |= set(chr(i) for i in range(0xA0, 0x100))  # Latin-1
    for f in glob.glob(os.path.join(SRC, "*.rs")):
        with open(f, encoding="utf-8") as fh:
            chars |= {c for c in fh.read() if ord(c) >= 0x20}
    # GB2312 全部符号区 + 一二级汉字（6763 字）
    for hi in range(0xA1, 0xF8):
        for lo in range(0xA1, 0xFF):
            try:
                chars.add(bytes([hi, lo]).decode("gb2312"))
            except UnicodeDecodeError:
                pass
    # 一些界面可能用到但不在 GB2312 里的常见符号
    chars |= set("•…—–─│┌┐└┘▾▴▶◀▲▼●○★☆■□◆◇⚠✕✓↻⟳⇩←↑→↓·×÷±°「」『』【】《》〈〉“”‘’、。，；：？！（）％")
    if include_big5:
        for hi in range(0xA4, 0xC7):
            for lo in range(0x40, 0x7F):
                try:
                    chars.add(bytes([hi, lo]).decode("big5"))
                except UnicodeDecodeError:
                    pass
            for lo in range(0xA1, 0xFF):
                try:
                    chars.add(bytes([hi, lo]).decode("big5"))
                except UnicodeDecodeError:
                    pass
    return "".join(sorted(c for c in chars if ord(c) >= 0x20))


def run(*args):
    subprocess.run([sys.executable, "-m", *args], check=True)


SUBSET_COMMON = [
    "--layout-features=",
    "--no-hinting",
    "--drop-tables+=GSUB,GPOS,GDEF,BASE,kern,DSIG",
    "--name-IDs=1,2,3,4,5,6",
    "--notdef-glyph",
    "--notdef-outline",
    "--recommended-glyphs",
]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--big5", action="store_true", help="额外纳入 Big5 一级常用繁体字")
    args = ap.parse_args()

    rnd = find_first(ROUND_CANDIDATES)
    if not rnd:
        sys.exit("找不到 ChillRoundGothic_Regular.ttf，请放到 native/tools/")
    rnd_light = find_first(ROUND_LIGHT_CANDIDATES)
    sym = find_first(SYMBOLS_CANDIDATES)
    if not sym:
        print("未找到 NotoSansSymbols2-Regular.ttf，跳过符号子集（保留现有文件）")
    os.makedirs(OUT, exist_ok=True)

    with tempfile.TemporaryDirectory() as tmp:
        chars = build_charset(args.big5)
        charset_file = os.path.join(tmp, "chars.txt")
        with open(charset_file, "w", encoding="utf-8") as fh:
            fh.write(chars)
        print(f"字符集：{len(chars)} 个字符")
        for src, out_name in ((rnd, "ChillRoundGothic-Regular.subset.ttf"), (rnd_light, "ChillRoundGothic-Light.subset.ttf")):
            if not src:
                print(f"未找到 {out_name} 的源字体，跳过")
                continue
            out = os.path.join(OUT, out_name)
            run("fontTools.subset", src, f"--text-file={charset_file}", f"--output-file={out}", *SUBSET_COMMON)
            print(f"  {out_name}: {os.path.getsize(out)/1024/1024:.2f} MB")
        if sym:
            sym_chars = os.path.join(tmp, "sym.txt")
            with open(sym_chars, "w", encoding="utf-8") as fh:
                fh.write("".join(sorted(set(SYMBOLS))))
            out = os.path.join(OUT, "NotoSansSymbols2.subset.ttf")
            run("fontTools.subset", sym, f"--text-file={sym_chars}", f"--output-file={out}", *SUBSET_COMMON)
            print(f"  NotoSansSymbols2.subset.ttf: {os.path.getsize(out)/1024:.1f} KB")


if __name__ == "__main__":
    main()
