#!/usr/bin/env python3
"""Extrai o runtime (o cabeçalho ELF executável) de um AppImage tipo 2, sem executá-lo.

    python3 -I extract-runtime.py appimagetool-x86_64.AppImage runtime-x86_64

O runtime de um AppImage é tudo antes do squashfs, e o squashfs começa logo depois da tabela de
seções do ELF (o próprio runtime calcula o deslocamento assim). Usamos o runtime embutido no
appimagetool de versão fixa (conferido por SHA-256 em build-appimage.sh), porque o runtime avulso
só é publicado como "continuous" (muda sem aviso). As seções com dados do AppImage de origem
(.upd_info: de onde ele se atualiza; .digest_md5, .sha256_sig, .sig_key: assinatura dele) são
zeradas, para o Bezra Mic não herdar a informação de atualização do appimagetool.
"""
import struct
import sys

CLEAR = {b".upd_info", b".digest_md5", b".sha256_sig", b".sig_key"}


def main(src: str, dst: str) -> None:
    with open(src, "rb") as f:
        head = f.read(64)
        if head[:4] != b"\x7fELF" or head[4] != 2 or head[5] != 1:
            sys.exit("não é um ELF de 64 bits little-endian")
        if head[8:11] != b"AI\x02":
            sys.exit("não é um AppImage tipo 2 (falta a assinatura AI\\x02)")
        shoff, = struct.unpack_from("<Q", head, 0x28)
        shentsize, shnum, shstrndx = struct.unpack_from("<HHH", head, 0x3A)
        size = shoff + shentsize * shnum
        f.seek(0)
        data = bytearray(f.read(size))
    if len(data) != size or size < 4096:
        sys.exit(f"tamanho do runtime inválido ({size})")

    def section(i):
        off = shoff + i * shentsize
        name, = struct.unpack_from("<I", data, off)
        sh_offset, sh_size = struct.unpack_from("<QQ", data, off + 0x18)
        return name, sh_offset, sh_size

    _, str_off, str_size = section(shstrndx)
    strtab = bytes(data[str_off:str_off + str_size])
    cleared = []
    for i in range(shnum):
        name_off, off, sz = section(i)
        name = strtab[name_off:strtab.index(b"\0", name_off)]
        if name in CLEAR and off + sz <= size:
            data[off:off + sz] = bytes(sz)
            cleared.append(name.decode())
    if ".upd_info" not in cleared:
        sys.exit("seção .upd_info não encontrada: runtime inesperado")
    with open(dst, "wb") as f:
        f.write(data)
    print(f"runtime: {size} bytes (seções zeradas: {', '.join(sorted(cleared))})")


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    main(sys.argv[1], sys.argv[2])
