#include <obs-module.h>
#include <graphics/graphics.h>
#include <algorithm>
#include <atomic>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <string>
#include <thread>
#include <vector>

#ifdef _WIN32
  #define WIN32_LEAN_AND_MEAN
  #include <winsock2.h>
  #include <ws2tcpip.h>
  #pragma comment(lib, "Ws2_32.lib")
  using socket_t = SOCKET;
  static constexpr socket_t invalid_socket_value = INVALID_SOCKET;
  static void close_socket(socket_t s) { if (s != INVALID_SOCKET) closesocket(s); }
#else
  #include <sys/socket.h>
  #include <netinet/in.h>
  #include <arpa/inet.h>
  #include <unistd.h>
  #include <sys/time.h>
  using socket_t = int;
  static constexpr socket_t invalid_socket_value = -1;
  static void close_socket(socket_t s) { if (s >= 0) close(s); }
#endif

OBS_DECLARE_MODULE()
OBS_MODULE_USE_DEFAULT_LOCALE("rubber-ring-cursor", "en-US")

struct CursorSource {
    obs_source_t *source = nullptr;
    uint32_t width = 1920, height = 1080;
    int monitor_x = 0, monitor_y = 0;
    uint32_t monitor_width = 1920, monitor_height = 1080;
    uint16_t port = 8767;
    float scale = 1.0f;
    uint32_t color = 0x8B5CF6;
    std::atomic<double> desktop_x{0.0}, desktop_y{0.0};
    std::atomic<bool> has_position{false}, running{true}, texture_dirty{true};
    std::thread receiver;
    socket_t socket_handle = invalid_socket_value;
    gs_texture_t *texture = nullptr;
    uint32_t texture_size = 320;
};

static const char *source_name(void *) { return obs_module_text("RubberRingCursor"); }

static uint32_t parse_color(const char *text)
{
    if (!text || !*text) return 0x8B5CF6;
    if (*text == '#') ++text;
    char *end = nullptr;
    unsigned long value = std::strtoul(text, &end, 16);
    if (end == text) return 0x8B5CF6;
    return static_cast<uint32_t>(value & 0xFFFFFFUL);
}

static void update_settings(CursorSource *ctx, obs_data_t *settings)
{
    ctx->width = static_cast<uint32_t>(std::max<int64_t>(1, obs_data_get_int(settings, "width")));
    ctx->height = static_cast<uint32_t>(std::max<int64_t>(1, obs_data_get_int(settings, "height")));
    ctx->monitor_x = static_cast<int>(obs_data_get_int(settings, "monitor_x"));
    ctx->monitor_y = static_cast<int>(obs_data_get_int(settings, "monitor_y"));
    ctx->monitor_width = static_cast<uint32_t>(std::max<int64_t>(1, obs_data_get_int(settings, "monitor_width")));
    ctx->monitor_height = static_cast<uint32_t>(std::max<int64_t>(1, obs_data_get_int(settings, "monitor_height")));
    ctx->scale = static_cast<float>(std::max(0.25, std::min(4.0, obs_data_get_double(settings, "scale"))));
    ctx->color = parse_color(obs_data_get_string(settings, "color"));
    ctx->texture_dirty.store(true);
}

static void receiver_loop(CursorSource *ctx)
{
#ifdef _WIN32
    WSADATA wsa{};
    if (WSAStartup(MAKEWORD(2, 2), &wsa) != 0) return;
#endif
    socket_t sock = socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP);
    if (sock == invalid_socket_value) {
#ifdef _WIN32
        WSACleanup();
#endif
        return;
    }
    ctx->socket_handle = sock;
    sockaddr_in address{};
    address.sin_family = AF_INET;
    address.sin_port = htons(ctx->port);
    address.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    if (bind(sock, reinterpret_cast<sockaddr *>(&address), sizeof(address)) != 0) {
        close_socket(sock); ctx->socket_handle = invalid_socket_value;
#ifdef _WIN32
        WSACleanup();
#endif
        return;
    }
#ifndef _WIN32
    timeval timeout{0, 250000};
    setsockopt(sock, SOL_SOCKET, SO_RCVTIMEO, &timeout, sizeof(timeout));
#else
    DWORD timeout = 250;
    setsockopt(sock, SOL_SOCKET, SO_RCVTIMEO, reinterpret_cast<const char *>(&timeout), sizeof(timeout));
#endif
    char buffer[128];
    while (ctx->running.load()) {
        const int received = static_cast<int>(recvfrom(sock, buffer, sizeof(buffer)-1, 0, nullptr, nullptr));
        if (received <= 0) continue;
        buffer[received] = '\0';
        double px = 0.0, py = 0.0;
        if (std::sscanf(buffer, "%lf,%lf", &px, &py) == 2) {
            ctx->desktop_x.store(px);
            ctx->desktop_y.store(py);
            ctx->has_position.store(true);
        }
    }
    close_socket(sock); ctx->socket_handle = invalid_socket_value;
#ifdef _WIN32
    WSACleanup();
#endif
}

static void *source_create(obs_data_t *settings, obs_source_t *source)
{
    auto *ctx = new CursorSource();
    ctx->source = source;
    update_settings(ctx, settings);
    ctx->receiver = std::thread(receiver_loop, ctx);
    return ctx;
}

static void source_update(void *data, obs_data_t *settings)
{
    auto *ctx = static_cast<CursorSource *>(data);
    update_settings(ctx, settings);
}

static void source_destroy(void *data)
{
    auto *ctx = static_cast<CursorSource *>(data);
    ctx->running.store(false);
    // The receive timeout ensures the worker wakes and exits promptly.
    if (ctx->receiver.joinable()) ctx->receiver.join();
    if (ctx->texture) {
        obs_enter_graphics();
        gs_texture_destroy(ctx->texture);
        obs_leave_graphics();
    }
    delete ctx;
}

static void source_defaults(obs_data_t *settings)
{
    obs_data_set_default_int(settings, "width", 1920);
    obs_data_set_default_int(settings, "height", 1080);
    obs_data_set_default_int(settings, "monitor_x", 0);
    obs_data_set_default_int(settings, "monitor_y", 0);
    obs_data_set_default_int(settings, "monitor_width", 1920);
    obs_data_set_default_int(settings, "monitor_height", 1080);
    obs_data_set_default_double(settings, "scale", 1.0);
    obs_data_set_default_string(settings, "color", "#8B5CF6");
}

static obs_properties_t *source_properties(void *)
{
    obs_properties_t *props = obs_properties_create();
    obs_properties_add_int(props, "width", "OBS canvas width", 1, 16384, 1);
    obs_properties_add_int(props, "height", "OBS canvas height", 1, 16384, 1);
    obs_properties_add_int(props, "monitor_x", "Monitor desktop X", -32768, 32768, 1);
    obs_properties_add_int(props, "monitor_y", "Monitor desktop Y", -32768, 32768, 1);
    obs_properties_add_int(props, "monitor_width", "Monitor width", 1, 16384, 1);
    obs_properties_add_int(props, "monitor_height", "Monitor height", 1, 16384, 1);
    obs_properties_add_float_slider(props, "scale", "Cursor scale", 0.25, 4.0, 0.05);
    obs_properties_add_text(props, "color", "Ring color (hex)", OBS_TEXT_DEFAULT);
    return props;
}

static uint32_t source_width(void *data) { return static_cast<CursorSource *>(data)->width; }
static uint32_t source_height(void *data) { return static_cast<CursorSource *>(data)->height; }

static void build_ring_texture(CursorSource *ctx)
{
    if (ctx->texture) { gs_texture_destroy(ctx->texture); ctx->texture = nullptr; }
    const uint32_t size = ctx->texture_size;
    const float cx = (size - 1) * 0.5f;
    const uint32_t r = (ctx->color >> 16) & 255;
    const uint32_t g = (ctx->color >> 8) & 255;
    const uint32_t b = ctx->color & 255;
    std::vector<uint8_t> pixels(size * size * 4, 0);
    const float ring_r = 28.0f * ctx->scale;
    const float thickness = 3.0f * ctx->scale;
    for (uint32_t py = 0; py < size; ++py) for (uint32_t px = 0; px < size; ++px) {
        const float dx = static_cast<float>(px)-cx, dy = static_cast<float>(py)-cx;
        const float distance = std::sqrt(dx*dx+dy*dy);
        const float delta = std::fabs(distance-ring_r);
        float alpha = 0.0f;
        if (delta <= thickness*0.5f) alpha = 0.96f;
        else if (delta < thickness*0.5f+7.0f*ctx->scale) alpha = 0.20f*(1.0f-(delta-thickness*0.5f)/(7.0f*ctx->scale));
        if (distance < 2.2f*ctx->scale) alpha = 0.95f;
        const size_t idx = (static_cast<size_t>(py)*size+px)*4;
        pixels[idx+0] = static_cast<uint8_t>(r);
        pixels[idx+1] = static_cast<uint8_t>(g);
        pixels[idx+2] = static_cast<uint8_t>(b);
        pixels[idx+3] = static_cast<uint8_t>(std::max(0.0f,std::min(1.0f,alpha))*255.0f);
    }
    const uint8_t *data = pixels.data();
    ctx->texture = gs_texture_create(size, size, GS_RGBA, 1, &data, 0);
    ctx->texture_dirty.store(false);
}

static void source_render(void *data, gs_effect_t *effect)
{
    auto *ctx = static_cast<CursorSource *>(data);
    if (!ctx->has_position.load()) return;
    if (ctx->texture_dirty.load() || !ctx->texture) build_ring_texture(ctx);
    if (!ctx->texture) return;
    const double px = ctx->desktop_x.load(), py = ctx->desktop_y.load();
    const double local_x = ((px - ctx->monitor_x) / static_cast<double>(ctx->monitor_width)) * ctx->width;
    const double local_y = ((py - ctx->monitor_y) / static_cast<double>(ctx->monitor_height)) * ctx->height;
    const float half = static_cast<float>(ctx->texture_size)*0.5f;
    if (!effect) return;
    gs_effect_set_texture(gs_effect_get_param_by_name(effect, "image"), ctx->texture);
    gs_matrix_push();
    gs_matrix_translate3f(static_cast<float>(local_x)-half, static_cast<float>(local_y)-half, 0.0f);
    while (gs_effect_loop(effect, "Draw")) {
        gs_draw_sprite(ctx->texture, 0, ctx->texture_size, ctx->texture_size);
    }
    gs_matrix_pop();
}

bool obs_module_load(void)
{
    static obs_source_info info{};
    info.id = "rubber_ring_cursor_source";
    info.type = OBS_SOURCE_TYPE_INPUT;
    info.output_flags = OBS_SOURCE_VIDEO;
    info.get_name = source_name;
    info.create = source_create;
    info.destroy = source_destroy;
    info.update = source_update;
    info.get_defaults = source_defaults;
    info.get_properties = source_properties;
    info.video_render = source_render;
    info.get_width = source_width;
    info.get_height = source_height;
    obs_register_source(&info);
    blog(LOG_INFO, "Rubber Ring Cursor source loaded (version %s)", RUBBER_RING_VERSION);
    return true;
}
