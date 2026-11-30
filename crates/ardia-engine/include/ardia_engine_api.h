#ifndef ARDIA_ENGINE_API_H_
#define ARDIA_ENGINE_API_H_

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define ARDIA_ENGINE_API_VERSION 2
#define ARDIA_ENGINE_API_MIN_VERSION 1
#define ARDIA_ENGINE_API_V1_SIZE 40
#define ARDIA_APP_ABI_VERSION 2

#define ARDIA_ENGINE_OK 0
#define ARDIA_ENGINE_ERROR_UNSUPPORTED 1
#define ARDIA_ENGINE_ERROR_BAD_ARGUMENT 2
#define ARDIA_ENGINE_ERROR_WRONG_THREAD 3
#define ARDIA_ENGINE_ERROR_STOPPING 4

#define ARDIA_ENGINE_FD_READABLE 0x1u
#define ARDIA_ENGINE_FD_WRITABLE 0x2u

#define ARDIA_ENGINE_SURFACE_NONE 0u
#define ARDIA_ENGINE_SURFACE_WIN32 1u
#define ARDIA_ENGINE_SURFACE_X11 2u
#define ARDIA_ENGINE_SURFACE_WAYLAND 3u

#define ARDIA_APP_START_OK 0

#define ARDIA_APP_ABI_VERSION_SYMBOL "ArdiaAppAbiVersion"
#define ARDIA_APP_START_SYMBOL "ArdiaAppStart"
#define ARDIA_APP_PRE_TRANSLATE_MESSAGE_SYMBOL "ArdiaAppPreTranslateMessage"
#define ARDIA_APP_STOP_SYMBOL "ArdiaAppStop"
#define ARDIA_APP_START_FAILURE_SYMBOL "ArdiaAppStartFailure"
#define ARDIA_APP_START_FAILURE_TEXT_SYMBOL "ArdiaAppStartFailureText"

#if defined(_WIN32)
#define ARDIA_APP_LIBRARY_NAME "ArdiaApp.dll"
#else
#define ARDIA_APP_LIBRARY_NAME "libardia_app.so"
#endif

typedef void (*ArdiaEngineReply)(void *context, const char *json);
typedef void (*ArdiaEngineEventSink)(void *context, const char *topic, const char *json);
typedef void (*ArdiaEngineTask)(void *context);
typedef void (*ArdiaEngineFdReady)(void *context, int32_t fd, uint32_t ready);
typedef void (*ArdiaEngineAsk)(void *context, const char *questionJson, ArdiaEngineReply answer, void *answerContext);

typedef struct ArdiaEngineDisplay {
  uint32_t size;
  uint32_t kind;
  const char *name;
  void *nativeDisplay;
} ArdiaEngineDisplay;

typedef struct ArdiaEngineWindowSurface {
  uint32_t size;
  uint32_t kind;
  uint64_t windowHandle;
  void *nativeDisplay;
  void *nativeSurface;
} ArdiaEngineWindowSurface;

typedef struct ArdiaEngineApi {
  uint32_t version;
  uint32_t size;
  void (*setEventSink)(ArdiaEngineEventSink sink, void *context);
  void (*hostCall)(const char *verb, const char *argsJson, uint64_t windowHandle, ArdiaEngineReply reply, void *context);
  void (*engineCall)(const char *name, const char *profileDir, const char *argsJson, ArdiaEngineReply reply, void *context);
  const char *(*testGateRefusal)(void);
  int32_t (*postTask)(uint64_t delayMicroseconds, ArdiaEngineTask task, void *context);
  uint64_t (*watchFd)(int32_t fd, uint32_t interest, ArdiaEngineFdReady ready, void *context);
  void (*unwatchFd)(uint64_t watch);
  const ArdiaEngineDisplay *(*display)(void);
  int32_t (*attachWindow)(const ArdiaEngineWindowSurface *surface);
  void (*detachWindow)(uint64_t windowHandle);
  void (*setQuestionHandler)(ArdiaEngineAsk ask, void *context);
  void (*setDisplayDispatch)(ArdiaEngineTask dispatch, void *context);
} ArdiaEngineApi;

typedef uint32_t (*ArdiaAppAbiVersionFunction)(void);
typedef int32_t (*ArdiaAppStartFunction)(const ArdiaEngineApi *engine);
typedef int32_t (*ArdiaAppPreTranslateFunction)(const void *message);
typedef void (*ArdiaAppStopFunction)(void);
typedef const char *(*ArdiaAppStartFailureTextFunction)(void);
typedef int (*ArdiaAppRunFunction)(void);
typedef const wchar_t *(*ArdiaAppStartFailureFunction)(void);

#ifdef __cplusplus
}
#endif

#endif
