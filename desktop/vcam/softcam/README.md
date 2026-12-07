# Bezra Cam (filtro DirectShow)

Código do [softcam](https://github.com/tshino/softcam) de tshino (licença MIT, ver `LICENSE`),
commit `fa38d892bd931b761588f9b7641ba49f006953f0`, com as `baseclasses` de exemplo do DirectShow
(Microsoft). Só os fontes da DLL foram copiados (sem exemplos, testes e projetos do Visual Studio).

Mudanças em relação ao original:

- nome do filtro `Bezra Cam` e CLSID próprio `{4D4E7DB2-F31B-466F-AE5A-D6B930FB4128}`;
- memória compartilhada e mutex com nomes próprios (`Bezra Cam/...`), para não conversar com
  outras câmeras baseadas no softcam;
- se um app abrir a câmera antes de o Bezra Mic começar a enviar, ela anuncia 1280×720 a 30 fps
  e mostra preto (no original o filtro ficava inválido até ser reaberto); a imagem aparece quando
  o envio começa, desde que no mesmo tamanho;
- `CMakeLists.txt` próprio, com CRT estático e saída `bezra-cam-x64.dll` / `bezra-cam-x86.dll`.

Compilação (Visual Studio 2022 / Build Tools):

```
cmake -S desktop/vcam/softcam -B build-x64 -A x64   && cmake --build build-x64 --config Release
cmake -S desktop/vcam/softcam -B build-x86 -A Win32 && cmake --build build-x86 --config Release
```

Registro (administrador): `regsvr32 bezra-cam-x64.dll` e
`%WINDIR%\SysWOW64\regsvr32 bezra-cam-x86.dll` (apps de 32 bits).
