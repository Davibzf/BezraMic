# Bezra Cam: filtro DirectShow (câmera virtual) baseado no softcam (MIT, tshino).
#
#   cmake -S desktop/vcam/softcam -B build-x64 -A x64   && cmake --build build-x64 --config Release
#   cmake -S desktop/vcam/softcam -B build-x86 -A Win32 && cmake --build build-x86 --config Release
#
# Gera bezra-cam-x64.dll / bezra-cam-x86.dll (CRT estático: a DLL é carregada dentro do Discord,
# Zoom, navegador etc., e não pode depender do Visual C++ Redistributable estar instalado).
cmake_minimum_required(VERSION 3.20)
project(bezra_cam CXX RC)

if(NOT MSVC)
  message(FATAL_ERROR "Bezra Cam só compila com MSVC (Windows).")
endif()

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_MSVC_RUNTIME_LIBRARY "MultiThreaded$<$<CONFIG:Debug>:Debug>")

if(CMAKE_SIZEOF_VOID_P EQUAL 8)
  set(BEZRA_ARCH x64)
else()
  set(BEZRA_ARCH x86)
endif()

set(SRC ${CMAKE_CURRENT_SOURCE_DIR}/src)

add_library(bezra_cam SHARED
  ${SRC}/baseclasses/amfilter.cpp
  ${SRC}/baseclasses/amvideo.cpp
  ${SRC}/baseclasses/combase.cpp
  ${SRC}/baseclasses/dllentry.cpp
  ${SRC}/baseclasses/dllsetup.cpp
  ${SRC}/baseclasses/mtype.cpp
  ${SRC}/baseclasses/source.cpp
  ${SRC}/baseclasses/winutil.cpp
  ${SRC}/baseclasses/wxdebug.cpp
  ${SRC}/baseclasses/wxlist.cpp
  ${SRC}/baseclasses/wxutil.cpp
  ${SRC}/softcamcore/DShowSoftcam.cpp
  ${SRC}/softcamcore/FrameBuffer.cpp
  ${SRC}/softcamcore/Misc.cpp
  ${SRC}/softcamcore/SenderAPI.cpp
  ${SRC}/softcamcore/Watchdog.cpp
  ${SRC}/softcam/softcam.cpp
  ${SRC}/softcam/softcam.def
  ${CMAKE_CURRENT_SOURCE_DIR}/bezra-cam.rc
)

target_include_directories(bezra_cam PRIVATE ${SRC} ${SRC}/baseclasses ${SRC}/softcam)
target_compile_definitions(bezra_cam PRIVATE
  WIN32 _WINDOWS UNICODE _UNICODE _CRT_SECURE_NO_WARNINGS
  $<$<NOT:$<CONFIG:Debug>>:NDEBUG>)
target_compile_options(bezra_cam PRIVATE /W3 /EHsc /utf-8 /guard:cf)
target_link_options(bezra_cam PRIVATE /guard:cf /DYNAMICBASE /NXCOMPAT)
target_link_libraries(bezra_cam PRIVATE
  strmiids winmm kernel32 user32 gdi32 advapi32 shell32 ole32 oleaut32 uuid)

set_target_properties(bezra_cam PROPERTIES
  OUTPUT_NAME "bezra-cam-${BEZRA_ARCH}"
  RUNTIME_OUTPUT_DIRECTORY_RELEASE ${CMAKE_BINARY_DIR}/out
  RUNTIME_OUTPUT_DIRECTORY_DEBUG ${CMAKE_BINARY_DIR}/out)
