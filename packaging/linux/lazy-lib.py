"""Makes a static stand-in for a system library that loads the real one at the first call.

    python3 packaging/linux/lazy-lib.py <name> <soname> <value when missing> <folder>

Linked ahead of the real library (appimage.sh puts <folder> first in the search path), it keeps
the library out of what the program needs to start: `ochre serve` then runs on a server without
sound or a keyboard library. Without the library every function returns the given value, which has
to be what that library's callers take for a failure. x86-64 only; needs cc, ar and nm, and the
real library installed.
"""

import pathlib
import subprocess
import sys

COMMON = r"""
    .text
common_{lib}:
    push %rdi; push %rsi; push %rdx; push %rcx; push %r8; push %r9; push %rax; push %r10
    sub $128, %rsp
    movups %xmm0, (%rsp); movups %xmm1, 16(%rsp); movups %xmm2, 32(%rsp); movups %xmm3, 48(%rsp)
    movups %xmm4, 64(%rsp); movups %xmm5, 80(%rsp); movups %xmm6, 96(%rsp); movups %xmm7, 112(%rsp)
    mov 192(%rsp), %rdi
    call ochre_lazy_{lib}
    mov %rax, %r11
    movups (%rsp), %xmm0; movups 16(%rsp), %xmm1; movups 32(%rsp), %xmm2; movups 48(%rsp), %xmm3
    movups 64(%rsp), %xmm4; movups 80(%rsp), %xmm5; movups 96(%rsp), %xmm6; movups 112(%rsp), %xmm7
    add $128, %rsp
    pop %r10; pop %rax; pop %r9; pop %r8; pop %rcx; pop %rdx; pop %rsi; pop %rdi
    add $8, %rsp
    jmp *%r11
"""

RESOLVE = r"""
#include <dlfcn.h>
#include <stdio.h>
#include <string.h>
extern void *ochre_lazy_slots_{lib}[];
static const char *const names[] = {{ {names} }};
static long missing(void) {{ return {value}; }}
static const char *no_text(void) {{ return "{soname} is not installed"; }}
__attribute__((visibility("hidden"))) void *ochre_lazy_{lib}(unsigned long i) {{
    /* dlopen counts references and takes its own lock, so two threads here do no harm. */
    void *lib = dlopen("{soname}", RTLD_NOW | RTLD_LOCAL);
    void *f = lib ? dlsym(lib, names[i]) : 0;
    if (!f) f = strstr(names[i], "strerror") ? (void *)no_text : (void *)missing;
    __atomic_store_n(&ochre_lazy_slots_{lib}[i], f, __ATOMIC_RELEASE);
    return f;
}}
"""


def main():
    lib, soname, value, folder = sys.argv[1:]
    out = pathlib.Path(folder)
    out.mkdir(parents=True, exist_ok=True)

    def run(*args):
        return subprocess.run(args, check=True, capture_output=True, text=True).stdout

    real = run("cc", f"-print-file-name={soname}").strip()
    symbols = [line.split() for line in run("nm", "-D", "--defined-only", real).splitlines()]
    names = sorted({s[2].split("@")[0] for s in symbols if s[1] in "TW"})
    assert names, f"{real} exports no functions"

    asm = [COMMON.replace("{lib}", lib)]
    slots = [f"    .data\n    .hidden ochre_lazy_slots_{lib}\n    .globl ochre_lazy_slots_{lib}\n    .balign 8\nochre_lazy_slots_{lib}:"]
    for i, name in enumerate(names):
        asm.append(f"    .globl {name}\n    .type {name}, @function\n{name}: jmp *ochre_lazy_slots_{lib}+{8 * i}(%rip)\n"
                   f"first_{i}: push ${i}; jmp common_{lib}")
        slots.append(f"    .quad first_{i}")
    end = '    .section .note.GNU-stack,"",@progbits\n'
    (out / f"{lib}.S").write_text("\n".join(asm + slots) + "\n" + end)
    (out / f"{lib}.c").write_text(RESOLVE.format(lib=lib, soname=soname, value=value,
                                                 names=", ".join(f'"{n}"' for n in names)))
    objects = []
    for source in (f"{lib}.S", f"{lib}.c"):
        objects.append(str(out / (source + ".o")))
        run("cc", "-O2", "-fPIC", "-c", "-o", objects[-1], str(out / source))
    archive = out / f"lib{lib}.a"
    archive.unlink(missing_ok=True)
    run("ar", "rcs", str(archive), *objects)
    print(f"{archive}: {len(names)} functions of {soname}")


if __name__ == "__main__":
    main()
