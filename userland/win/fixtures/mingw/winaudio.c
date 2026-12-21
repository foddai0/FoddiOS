/* Windows sound: winmm and WASAPI on FoddiOS's audiod (ADR-0084).
 *
 * Plays one tone through each API, one after the other, so that the sound
 * test's WAV recording holds each alone (tools/wavcheck.py):
 *   - waveOut, 660 Hz, 16-bit mono at 22050 Hz (resampled by winrun);
 *   - PlaySound(SND_MEMORY), 550 Hz, 8-bit mono at 11025 Hz;
 *   - WASAPI shared mode, 880 Hz, in the mix format (float, 48 kHz,
 *     stereo), event driven.
 * Then it records 300 ms with waveIn and with WASAPI capture. QEMU feeds
 * the card's line in with silence, so the check is that the frames
 * arrive, on time, and are quiet.
 *
 * The sound test starts it together with the native audio-check, so it
 * first waits until audio-check's tones are over. Exit code 70 when
 * every check passes.
 *
 * The sound controls test (ADR-0090) starts a copy of it named
 * recorder.exe from the Start menu: that one has no permission to record,
 * so waveInStart fails until the user allows it on the desktop's
 * question. It records for six seconds, then once more until the user
 * turns the microphone off in Settings, and ends with code 71.
 */
#define COBJMACROS
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <mmsystem.h>
#include <mmdeviceapi.h>
#include <audioclient.h>
#include <math.h>
#include <stdio.h>
#include <string.h>

static int failures;

#define CHECK(cond, what)                                   \
    do {                                                    \
        if (!(cond)) {                                      \
            printf("winaudio.exe: FAILED: %s\n", what);     \
            failures++;                                     \
        }                                                   \
    } while (0)

static const GUID CLSID_Enumerator = {0xbcde0395, 0xe52f, 0x467c, {0x8e, 0x3d, 0xc4, 0x57, 0x92, 0x91, 0x69, 0x2e}};
static const GUID IID_Enumerator = {0xa95664d2, 0x9614, 0x4f35, {0xa7, 0x46, 0xde, 0x8d, 0xb6, 0x36, 0x17, 0xe6}};
static const GUID IID_Client = {0x1cb9ad4c, 0xdbfa, 0x4c32, {0xb1, 0x78, 0xc2, 0xf5, 0x68, 0xa7, 0x03, 0xb2}};
static const GUID IID_Render = {0xf294acfc, 0x3146, 0x4483, {0xa7, 0xbf, 0xad, 0xdc, 0xa7, 0xc2, 0x60, 0xe2}};
static const GUID IID_Capture = {0xc8adbd64, 0xe71e, 0x48a0, {0xa4, 0xde, 0x18, 0x5c, 0x39, 0x5c, 0xd3, 0x17}};
static const GUID IID_Clock = {0xcd63314f, 0x3fba, 0x4a1b, {0x81, 0x2c, 0xef, 0x96, 0x35, 0x87, 0x28, 0xe7}};

#define AMPLITUDE 0.5

/* The waveOut part: a tone in two buffers, each finished with a callback
 * event, the position read back, then the device closed. */
static void wave_out(void)
{
    enum { RATE = 22050, SECONDS = 2, HALF = RATE * SECONDS / 2 };
    static short tone[RATE * SECONDS];
    for (int i = 0; i < RATE * SECONDS; i++)
        tone[i] = (short)(32767 * AMPLITUDE * sin(2 * M_PI * 660 * i / RATE));

    CHECK(waveOutGetNumDevs() == 1, "waveOutGetNumDevs");
    WAVEOUTCAPSW caps;
    MMRESULT r = waveOutGetDevCapsW(WAVE_MAPPER, &caps, sizeof caps);
    CHECK(r == MMSYSERR_NOERROR && caps.wChannels == 2, "waveOutGetDevCaps");

    WAVEFORMATEX fmt = {WAVE_FORMAT_PCM, 1, RATE, RATE * 2, 2, 16, 0};
    HANDLE done = CreateEventW(NULL, FALSE, FALSE, NULL);
    HWAVEOUT out;
    r = waveOutOpen(&out, WAVE_MAPPER, &fmt, (DWORD_PTR)done, 0, CALLBACK_EVENT);
    CHECK(r == MMSYSERR_NOERROR, "waveOutOpen");
    if (r != MMSYSERR_NOERROR)
        return;
    /* The open itself signals the event (WOM_OPEN). */
    CHECK(WaitForSingleObject(done, 1000) == WAIT_OBJECT_0, "WOM_OPEN event");

    WAVEHDR hdr[2];
    memset(hdr, 0, sizeof hdr);
    DWORD start = timeGetTime();
    for (int i = 0; i < 2; i++) {
        hdr[i].lpData = (LPSTR)(tone + i * HALF);
        hdr[i].dwBufferLength = HALF * 2;
        CHECK(waveOutPrepareHeader(out, &hdr[i], sizeof hdr[i]) == MMSYSERR_NOERROR, "waveOutPrepareHeader");
        CHECK(waveOutWrite(out, &hdr[i], sizeof hdr[i]) == MMSYSERR_NOERROR, "waveOutWrite");
    }
    for (int i = 0; i < 2; i++) {
        while (!(hdr[i].dwFlags & WHDR_DONE)) {
            if (WaitForSingleObject(done, 5000) != WAIT_OBJECT_0)
                break;
        }
        CHECK(hdr[i].dwFlags & WHDR_DONE, "a waveOut buffer finished");
    }
    DWORD took = timeGetTime() - start;
    MMTIME pos = {TIME_SAMPLES};
    CHECK(waveOutGetPosition(out, &pos, sizeof pos) == MMSYSERR_NOERROR && pos.wType == TIME_SAMPLES &&
              pos.u.sample >= RATE * SECONDS * 9 / 10,
          "waveOutGetPosition");
    /* Two seconds of sound take about two seconds. */
    CHECK(took >= 1500 && took < 6000, "waveOut timing");
    for (int i = 0; i < 2; i++)
        CHECK(waveOutUnprepareHeader(out, &hdr[i], sizeof hdr[i]) == MMSYSERR_NOERROR, "waveOutUnprepareHeader");
    CHECK(waveOutClose(out) == MMSYSERR_NOERROR, "waveOutClose");
    CloseHandle(done);
    printf("winaudio.exe: waveOut played 660 Hz, %lu samples in %lu ms\n", (unsigned long)pos.u.sample,
           (unsigned long)(took / 100 * 100));
}

/* PlaySound from memory: a RIFF file built here, played synchronously. */
static void play_sound(void)
{
    enum { RATE = 11025, FRAMES = RATE * 3 / 2 };
    static unsigned char file[44 + FRAMES];
    unsigned char *p = file;
    DWORD v;
    memcpy(p, "RIFF", 4);
    v = 36 + FRAMES;
    memcpy(p + 4, &v, 4);
    memcpy(p + 8, "WAVEfmt ", 8);
    v = 16;
    memcpy(p + 16, &v, 4);
    PCMWAVEFORMAT fmt = {{WAVE_FORMAT_PCM, 1, RATE, RATE, 1}, 8};
    memcpy(p + 20, &fmt, 16);
    memcpy(p + 36, "data", 4);
    v = FRAMES;
    memcpy(p + 40, &v, 4);
    for (int i = 0; i < FRAMES; i++)
        p[44 + i] = (unsigned char)(128 + 127 * AMPLITUDE * sin(2 * M_PI * 550 * i / RATE));

    DWORD start = timeGetTime();
    BOOL ok = PlaySoundW((LPCWSTR)file, NULL, SND_MEMORY | SND_SYNC | SND_NODEFAULT);
    DWORD took = timeGetTime() - start;
    CHECK(ok, "PlaySound");
    CHECK(took >= 1000 && took < 5000, "PlaySound waits for the sound");
    printf("winaudio.exe: PlaySound played 550 Hz\n");
}

static IMMDevice *device(IMMDeviceEnumerator *e, EDataFlow flow)
{
    IMMDevice *d = NULL;
    HRESULT hr = IMMDeviceEnumerator_GetDefaultAudioEndpoint(e, flow, eConsole, &d);
    CHECK(SUCCEEDED(hr) && d, "GetDefaultAudioEndpoint");
    return d;
}

/* WASAPI playback: the mix format, an event-driven render loop. */
static void wasapi_render(IMMDeviceEnumerator *e)
{
    IMMDevice *dev = device(e, eRender);
    if (!dev)
        return;
    IAudioClient *client = NULL;
    HRESULT hr = IMMDevice_Activate(dev, &IID_Client, CLSCTX_ALL, NULL, (void **)&client);
    CHECK(SUCCEEDED(hr) && client, "IMMDevice::Activate");
    if (!client)
        return;
    WAVEFORMATEX *mix = NULL;
    hr = IAudioClient_GetMixFormat(client, &mix);
    CHECK(SUCCEEDED(hr) && mix && mix->nSamplesPerSec == 48000 && mix->nChannels == 2 &&
              mix->wBitsPerSample == 32 && mix->wFormatTag == WAVE_FORMAT_EXTENSIBLE,
          "GetMixFormat");
    if (!mix)
        return;
    REFERENCE_TIME period = 0, minimum = 0;
    CHECK(SUCCEEDED(IAudioClient_GetDevicePeriod(client, &period, &minimum)) && period > 0, "GetDevicePeriod");
    hr = IAudioClient_Initialize(client, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, 0, 0, mix,
                                 NULL);
    CHECK(SUCCEEDED(hr), "IAudioClient::Initialize");
    HANDLE ready = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(SUCCEEDED(IAudioClient_SetEventHandle(client, ready)), "SetEventHandle");
    UINT32 size = 0;
    CHECK(SUCCEEDED(IAudioClient_GetBufferSize(client, &size)) && size >= 480, "GetBufferSize");
    IAudioRenderClient *render = NULL;
    hr = IAudioClient_GetService(client, &IID_Render, (void **)&render);
    CHECK(SUCCEEDED(hr) && render, "GetService(IAudioRenderClient)");
    IAudioClock *clock = NULL;
    CHECK(SUCCEEDED(IAudioClient_GetService(client, &IID_Clock, (void **)&clock)) && clock,
          "GetService(IAudioClock)");
    if (!render || !clock || size == 0) {
        CoTaskMemFree(mix);
        return;
    }

    const UINT32 total = 48000 * 3 / 2;
    UINT32 written = 0;
    BYTE *data;
    /* Fill the buffer once before starting, as programs do. */
    if (SUCCEEDED(IAudioRenderClient_GetBuffer(render, size, &data))) {
        float *f = (float *)data;
        for (UINT32 i = 0; i < size; i++, written++)
            f[2 * i] = f[2 * i + 1] = (float)(AMPLITUDE * sin(2 * M_PI * 880 * written / 48000.0));
        IAudioRenderClient_ReleaseBuffer(render, size, 0);
    }
    DWORD start = timeGetTime();
    CHECK(SUCCEEDED(IAudioClient_Start(client)), "IAudioClient::Start");
    int waits = 0;
    while (written < total) {
        if (WaitForSingleObject(ready, 2000) != WAIT_OBJECT_0) {
            CHECK(0, "the render event is signalled");
            break;
        }
        waits++;
        UINT32 padding = 0;
        if (FAILED(IAudioClient_GetCurrentPadding(client, &padding)))
            break;
        UINT32 n = size - padding;
        if (n > total - written)
            n = total - written;
        if (n == 0)
            continue;
        if (FAILED(IAudioRenderClient_GetBuffer(render, n, &data)))
            break;
        float *f = (float *)data;
        for (UINT32 i = 0; i < n; i++, written++)
            f[2 * i] = f[2 * i + 1] = (float)(AMPLITUDE * sin(2 * M_PI * 880 * written / 48000.0));
        IAudioRenderClient_ReleaseBuffer(render, n, 0);
    }
    /* Let the queued part play out. */
    for (int i = 0; i < 100; i++) {
        UINT32 padding = 1;
        IAudioClient_GetCurrentPadding(client, &padding);
        if (padding == 0)
            break;
        Sleep(10);
    }
    DWORD took = timeGetTime() - start;
    UINT64 freq = 0, played = 0;
    CHECK(SUCCEEDED(IAudioClock_GetFrequency(clock, &freq)) && freq > 0, "IAudioClock::GetFrequency");
    CHECK(SUCCEEDED(IAudioClock_GetPosition(clock, &played, NULL)), "IAudioClock::GetPosition");
    CHECK(freq && played * 48000 / freq >= total * 8 / 10, "the clock counts the frames played");
    CHECK(took >= 1000 && took < 6000, "WASAPI timing");
    CHECK(waits > 10, "the render event comes once a period");
    CHECK(SUCCEEDED(IAudioClient_Stop(client)), "IAudioClient::Stop");
    IAudioClock_Release(clock);
    IAudioRenderClient_Release(render);
    IAudioClient_Release(client);
    IMMDevice_Release(dev);
    CloseHandle(ready);
    CoTaskMemFree(mix);
    printf("winaudio.exe: WASAPI played 880 Hz, %u frames\n", total);
}

/* waveIn: two buffers of 150 ms each at 16 kHz mono. */
static void wave_in(void)
{
    enum { RATE = 16000, FRAMES = RATE * 15 / 100 };
    static short buf[2][FRAMES];
    CHECK(waveInGetNumDevs() == 1, "waveInGetNumDevs");
    WAVEFORMATEX fmt = {WAVE_FORMAT_PCM, 1, RATE, RATE * 2, 2, 16, 0};
    HANDLE done = CreateEventW(NULL, FALSE, FALSE, NULL);
    HWAVEIN in;
    MMRESULT r = waveInOpen(&in, WAVE_MAPPER, &fmt, (DWORD_PTR)done, 0, CALLBACK_EVENT);
    CHECK(r == MMSYSERR_NOERROR, "waveInOpen");
    if (r != MMSYSERR_NOERROR)
        return;
    WAVEHDR hdr[2];
    memset(hdr, 0, sizeof hdr);
    for (int i = 0; i < 2; i++) {
        memset(buf[i], 0x55, sizeof buf[i]);
        hdr[i].lpData = (LPSTR)buf[i];
        hdr[i].dwBufferLength = sizeof buf[i];
        CHECK(waveInPrepareHeader(in, &hdr[i], sizeof hdr[i]) == MMSYSERR_NOERROR, "waveInPrepareHeader");
        CHECK(waveInAddBuffer(in, &hdr[i], sizeof hdr[i]) == MMSYSERR_NOERROR, "waveInAddBuffer");
    }
    CHECK(waveInStart(in) == MMSYSERR_NOERROR, "waveInStart");
    DWORD start = timeGetTime();
    while (!(hdr[1].dwFlags & WHDR_DONE) && timeGetTime() - start < 5000)
        WaitForSingleObject(done, 500);
    DWORD recorded = hdr[0].dwBytesRecorded + hdr[1].dwBytesRecorded;
    CHECK(recorded == sizeof buf, "waveIn filled both buffers");
    int loudest = 0;
    for (int i = 0; i < 2; i++)
        for (int j = 0; j < FRAMES; j++)
            if (abs(buf[i][j]) > loudest)
                loudest = abs(buf[i][j]);
    /* QEMU's line in is silent; 0x5555 left over would mean no copy. */
    CHECK(loudest < 1000, "the recording is the line in's silence");
    CHECK(waveInStop(in) == MMSYSERR_NOERROR, "waveInStop");
    CHECK(waveInReset(in) == MMSYSERR_NOERROR, "waveInReset");
    for (int i = 0; i < 2; i++)
        waveInUnprepareHeader(in, &hdr[i], sizeof hdr[i]);
    CHECK(waveInClose(in) == MMSYSERR_NOERROR, "waveInClose");
    CloseHandle(done);
    printf("winaudio.exe: waveIn recorded %lu bytes\n", (unsigned long)recorded);
}

/* WASAPI capture: polled packets for 300 ms. */
static void wasapi_capture(IMMDeviceEnumerator *e)
{
    IMMDevice *dev = device(e, eCapture);
    if (!dev)
        return;
    IAudioClient *client = NULL;
    IMMDevice_Activate(dev, &IID_Client, CLSCTX_ALL, NULL, (void **)&client);
    CHECK(client != NULL, "Activate (capture)");
    if (!client)
        return;
    WAVEFORMATEX *mix = NULL;
    IAudioClient_GetMixFormat(client, &mix);
    HRESULT hr = IAudioClient_Initialize(client, AUDCLNT_SHAREMODE_SHARED, 0, 2000000, 0, mix, NULL);
    CHECK(SUCCEEDED(hr), "IAudioClient::Initialize (capture)");
    IAudioCaptureClient *cap = NULL;
    IAudioClient_GetService(client, &IID_Capture, (void **)&cap);
    CHECK(cap != NULL, "GetService(IAudioCaptureClient)");
    if (!cap || !mix)
        return;
    CHECK(SUCCEEDED(IAudioClient_Start(client)), "IAudioClient::Start (capture)");
    UINT32 frames = 0;
    float loudest = 0;
    DWORD start = timeGetTime();
    while (timeGetTime() - start < 300) {
        Sleep(20);
        UINT32 next = 0;
        while (SUCCEEDED(IAudioCaptureClient_GetNextPacketSize(cap, &next)) && next) {
            BYTE *data;
            UINT32 n;
            DWORD flags;
            if (FAILED(IAudioCaptureClient_GetBuffer(cap, &data, &n, &flags, NULL, NULL)))
                break;
            if (!(flags & AUDCLNT_BUFFERFLAGS_SILENT)) {
                const float *f = (const float *)data;
                for (UINT32 i = 0; i < n * 2; i++)
                    if (fabsf(f[i]) > loudest)
                        loudest = fabsf(f[i]);
            }
            frames += n;
            IAudioCaptureClient_ReleaseBuffer(cap, n);
        }
    }
    IAudioClient_Stop(client);
    /* About 300 ms at 48 kHz; generous bounds for a busy emulator. */
    CHECK(frames >= 48000 / 10 && frames <= 48000, "WASAPI captured about 300 ms");
    CHECK(loudest < 0.05f, "the WASAPI recording is silent");
    IAudioCaptureClient_Release(cap);
    IAudioClient_Release(client);
    IMMDevice_Release(dev);
    CoTaskMemFree(mix);
    printf("winaudio.exe: WASAPI captured %s\n", frames ? "frames" : "nothing");
}

/* recorder.exe: starts recording as soon as the user allows it. */
static int recorder(void)
{
    enum { RATE = 16000, FRAMES = RATE / 2, BUFFERS = 12 };
    static short buf[BUFFERS][FRAMES];
    static WAVEHDR hdr[BUFFERS];
    WAVEFORMATEX fmt = {WAVE_FORMAT_PCM, 1, RATE, RATE * 2, 2, 16, 0};
    HWAVEIN in;
    CHECK(waveInGetNumDevs() == 1, "waveInGetNumDevs before the permission");
    if (waveInOpen(&in, WAVE_MAPPER, &fmt, 0, 0, CALLBACK_NULL) != MMSYSERR_NOERROR) {
        printf("recorder.exe: FAILED: waveInOpen\n");
        return 1;
    }
    for (int i = 0; i < BUFFERS; i++) {
        hdr[i].lpData = (LPSTR)buf[i];
        hdr[i].dwBufferLength = sizeof buf[i];
        waveInPrepareHeader(in, &hdr[i], sizeof hdr[i]);
        waveInAddBuffer(in, &hdr[i], sizeof hdr[i]);
    }
    MMRESULT r = waveInStart(in);
    if (r != MMSYSERR_NOTENABLED) {
        printf("recorder.exe: FAILED: recording without permission gave %u\n", (unsigned)r);
        return 1;
    }
    printf("recorder.exe: recording is not allowed yet\n");
    for (int i = 0; i < 480 && r != MMSYSERR_NOERROR; i++) {
        Sleep(250);
        r = waveInStart(in);
    }
    if (r != MMSYSERR_NOERROR) {
        printf("recorder.exe: FAILED: nobody allowed it in two minutes\n");
        return 1;
    }
    printf("recorder.exe: recording\n");
    DWORD recorded = 0;
    for (int i = 0; i < 80 && !(hdr[BUFFERS - 1].dwFlags & WHDR_DONE); i++)
        Sleep(250);
    for (int i = 0; i < BUFFERS; i++)
        recorded += hdr[i].dwBytesRecorded;
    waveInReset(in);
    CHECK(recorded == sizeof buf, "the allowed recording filled its buffers");

    for (int i = 0; i < BUFFERS; i++)
        waveInAddBuffer(in, &hdr[i], sizeof hdr[i]);
    CHECK(waveInStart(in) == MMSYSERR_NOERROR, "waveInStart again");
    printf("recorder.exe: recorded %lu bytes after the permission\n", (unsigned long)recorded);
    /* Buffers are done every half second; none for three means that the
     * recording was stopped from outside. */
    int done = 0, quiet = 0;
    while (done < 60 && quiet < 12) {
        WAVEHDR *next = &hdr[done % BUFFERS];
        Sleep(250);
        quiet++;
        if (next->dwFlags & WHDR_DONE) {
            waveInAddBuffer(in, next, sizeof *next);
            done++;
            quiet = 0;
        }
    }
    CHECK(done < 60, "turning the microphone off stops the recording");
    CHECK(waveInStart(in) == MMSYSERR_NOTENABLED, "waveInStart with the microphone off");
    waveInReset(in);
    waveInClose(in);
    if (done < 60)
        printf("recorder.exe: the user stopped the recording\n");
    return failures ? 1 : 71;
}

int main(int argc, char **argv)
{
    if (argc > 0 && strstr(argv[0], "recorder"))
        return recorder();
    /* Wait for the sound card, then for audio-check's tones to end. */
    for (int i = 0; i < 300 && waveOutGetNumDevs() == 0; i++)
        Sleep(100);
    CHECK(timeBeginPeriod(1) == TIMERR_NOERROR, "timeBeginPeriod");
    Sleep(12000);
    printf("winaudio.exe: starting\n");

    wave_out();
    play_sound();

    CHECK(SUCCEEDED(CoInitializeEx(NULL, COINIT_MULTITHREADED)), "CoInitializeEx");
    IMMDeviceEnumerator *e = NULL;
    HRESULT hr = CoCreateInstance(&CLSID_Enumerator, NULL, CLSCTX_ALL, &IID_Enumerator, (void **)&e);
    CHECK(SUCCEEDED(hr) && e, "CoCreateInstance(MMDeviceEnumerator)");
    if (e) {
        IMMDeviceCollection *list = NULL;
        UINT count = 0;
        hr = IMMDeviceEnumerator_EnumAudioEndpoints(e, eAll, DEVICE_STATE_ACTIVE, &list);
        CHECK(SUCCEEDED(hr) && list && SUCCEEDED(IMMDeviceCollection_GetCount(list, &count)) && count == 2,
              "EnumAudioEndpoints");
        if (list)
            IMMDeviceCollection_Release(list);
        wasapi_render(e);
    }
    wave_in();
    if (e) {
        wasapi_capture(e);
        IMMDeviceEnumerator_Release(e);
    }
    CoUninitialize();
    timeEndPeriod(1);

    if (failures) {
        printf("winaudio.exe: %d check(s) failed\n", failures);
        return 1;
    }
    printf("winaudio.exe: All sound checks passed\n");
    return 70;
}
