#include "softcam.h"

#include <olectl.h>
#include <wchar.h>
#include <initguid.h>

#include <softcamcore/DShowSoftcam.h>
#include <softcamcore/SenderAPI.h>


// Bezra Cam: CLSID proprio (diferente do softcam original), para nunca colidir com outras
// cameras virtuais baseadas no softcam instaladas no mesmo PC.
// {4D4E7DB2-F31B-466F-AE5A-D6B930FB4128}
DEFINE_GUID(CLSID_DShowSoftcam,
0x4d4e7db2, 0xf31b, 0x466f, 0xae, 0x5a, 0xd6, 0xb9, 0x30, 0xfb, 0x41, 0x28);


namespace {

// Setup data

const wchar_t FILTER_NAME[] = L"Bezra Cam";
const GUID &FILTER_CLASSID = CLSID_DShowSoftcam;

const AMOVIESETUP_MEDIATYPE s_pin_types[] =
{
    {
        &MEDIATYPE_Video,       // Major type
        &MEDIASUBTYPE_NULL      // Minor type
    }
};

const AMOVIESETUP_PIN s_pins[] =
{
    {
        const_cast<LPWSTR>(L"Output"),  // Pin string name
        FALSE,                  // Is it rendered
        TRUE,                   // Is it an output
        FALSE,                  // Can we have none
        FALSE,                  // Can we have many
        &CLSID_NULL,            // Connects to filter
        NULL,                   // Connects to pin
        1,                      // Number of types
        s_pin_types             // Pin details
    }
};

const REGFILTER2 s_reg_filter2 =
{
    1,
    MERIT_DO_NOT_USE,
    1,
    s_pins
};

CUnknown * WINAPI CreateSoftcamInstance(LPUNKNOWN lpunk, HRESULT *phr)
{
    return softcam::Softcam::CreateInstance(lpunk, FILTER_CLASSID, phr);
}

} // namespace

// COM global table of objects in this dll

CFactoryTemplate g_Templates[] =
{
    {
        FILTER_NAME,
        &FILTER_CLASSID,
        &CreateSoftcamInstance,
        NULL,
        nullptr
    }
};
int g_cTemplates = sizeof(g_Templates) / sizeof(g_Templates[0]);


static HRESULT RegisterImpl()
{
    HRESULT hr = AMovieDllRegisterServer2(TRUE);
    if (FAILED(hr))
    {
        return hr;
    }
    hr = CoInitialize(nullptr);
    if (FAILED(hr))
    {
        return hr;
    }
    do
    {
        IFilterMapper2 *pFM2 = nullptr;
        hr = CoCreateInstance(
                CLSID_FilterMapper2, nullptr, CLSCTX_INPROC_SERVER,
                IID_IFilterMapper2, (void**)&pFM2);
        if (FAILED(hr))
        {
            break;
        }
        pFM2->UnregisterFilter(
                &CLSID_VideoInputDeviceCategory,
                0,
                FILTER_CLASSID);
        hr = pFM2->RegisterFilter(
                FILTER_CLASSID,
                FILTER_NAME,
                0,
                &CLSID_VideoInputDeviceCategory,
                FILTER_NAME,
                &s_reg_filter2);
        pFM2->Release();
    } while (0);
    CoFreeUnusedLibraries();
    CoUninitialize();
    return hr;
}

static HRESULT UnregisterImpl()
{
    HRESULT hr = AMovieDllRegisterServer2(FALSE);
    if (FAILED(hr))
    {
        return hr;
    }
    hr = CoInitialize(nullptr);
    if (FAILED(hr))
    {
        return hr;
    }
    do
    {
        IFilterMapper2 *pFM2 = nullptr;
        hr = CoCreateInstance(
                CLSID_FilterMapper2, nullptr, CLSCTX_INPROC_SERVER,
                IID_IFilterMapper2, (void**)&pFM2);
        if (FAILED(hr))
        {
            break;
        }
        hr = pFM2->UnregisterFilter(
                &CLSID_VideoInputDeviceCategory,
                FILTER_NAME,
                FILTER_CLASSID);
        pFM2->Release();
    } while (0);
    CoFreeUnusedLibraries();
    CoUninitialize();
    return hr;
}

// Bezra Cam: o registro sempre grava no escopo pedido, nunca no "HKCR mesclado".
// Sem isto, um registro no computador (regsvr32 elevado) feito quando ja existe o registro do
// usuario iria parar em HKCU (o Windows grava em HKCU as chaves de HKCR que ja existem la).
//     regsvr32 /s bezra-cam-x64.dll                 -> HKLM\Software\Classes (administrador)
//     regsvr32 /s /n /i:user bezra-cam-x64.dll      -> HKCU\Software\Classes (sem administrador)
//     (com /u para remover)
// Apps comuns enxergam os dois; apps rodando como administrador ignoram o registro do usuario.
static HRESULT WithClassesRoot(HKEY root, bool install)
{
    HKEY classes = nullptr;
    LONG rc = RegCreateKeyExW(root, L"Software\\Classes", 0, nullptr, 0,
                              KEY_ALL_ACCESS, nullptr, &classes, nullptr);
    if (rc != ERROR_SUCCESS)
    {
        return HRESULT_FROM_WIN32(rc);
    }
    rc = RegOverridePredefKey(HKEY_CLASSES_ROOT, classes);
    HRESULT hr = HRESULT_FROM_WIN32(rc);
    if (rc == ERROR_SUCCESS)
    {
        hr = install ? RegisterImpl() : UnregisterImpl();
        RegOverridePredefKey(HKEY_CLASSES_ROOT, nullptr);
    }
    RegCloseKey(classes);
    return hr;
}

STDAPI DllRegisterServer()
{
    return WithClassesRoot(HKEY_LOCAL_MACHINE, true);
}

STDAPI DllUnregisterServer()
{
    return WithClassesRoot(HKEY_LOCAL_MACHINE, false);
}

STDAPI DllInstall(BOOL bInstall, LPCWSTR pszCmdLine)
{
    const bool per_user = pszCmdLine && _wcsicmp(pszCmdLine, L"user") == 0;
    return WithClassesRoot(per_user ? HKEY_CURRENT_USER : HKEY_LOCAL_MACHINE, bInstall != FALSE);
}

extern "C" BOOL WINAPI DllEntryPoint(HINSTANCE, ULONG, LPVOID);

BOOL APIENTRY DllMain(HANDLE hModule, DWORD  dwReason, LPVOID lpReserved)
{
    return DllEntryPoint((HINSTANCE)(hModule), dwReason, lpReserved);
}


//
// Softcam Sender API
//

extern "C" scCamera scCreateCamera(int width, int height, float framerate)
{
    return softcam::sender::CreateCamera(width, height, framerate);
}

extern "C" void     scDeleteCamera(scCamera camera)
{
    return softcam::sender::DeleteCamera(camera);
}

extern "C" void     scSendFrame(scCamera camera, const void* image_bits)
{
    return softcam::sender::SendFrame(camera, image_bits);
}

extern "C" bool     scWaitForConnection(scCamera camera, float timeout)
{
    return softcam::sender::WaitForConnection(camera, timeout);
}

extern "C" bool     scIsConnected(scCamera camera)
{
    return softcam::sender::IsConnected(camera);
}
