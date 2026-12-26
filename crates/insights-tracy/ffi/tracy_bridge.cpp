#include "tracy_bridge.hpp"

#include <cstdio>
#include <cstring>
#include <exception>
#include <memory>
#include <string>
#include <unordered_map>
#include <vector>

#include "TracyFileRead.hpp"
#include "TracyFileWrite.hpp"
#include "TracyWorker.hpp"

namespace {

void write_error(char* err_buf, size_t err_buf_len, const char* msg) {
    if (!err_buf || err_buf_len == 0) {
        return;
    }
    if (!msg) {
        err_buf[0] = '\0';
        return;
    }
    std::snprintf(err_buf, err_buf_len, "%s", msg);
}

const char* safe_cstr(const char* s) {
    return s ? s : "";
}

const char* gpu_backend_label(tracy::GpuContextType type) {
    switch (type) {
        case tracy::GpuContextType::OpenGl:
            return "OpenGL";
        case tracy::GpuContextType::Vulkan:
            return "Vulkan";
        case tracy::GpuContextType::OpenCL:
            return "OpenCL";
        case tracy::GpuContextType::Direct3D12:
            return "Direct3D 12";
        case tracy::GpuContextType::Direct3D11:
            return "Direct3D 11";
        case tracy::GpuContextType::Metal:
            return "Metal";
        case tracy::GpuContextType::CUDA:
            return "CUDA";
        case tracy::GpuContextType::Rocprof:
            return "ROCm";
        case tracy::GpuContextType::WebGPU:
            return "WebGPU";
        case tracy::GpuContextType::Custom:
            return "Custom";
        default:
            return "";
    }
}

const char* plot_unit_label(tracy::PlotValueFormatting format) {
    switch (format) {
        case tracy::PlotValueFormatting::Memory:
            return "bytes";
        case tracy::PlotValueFormatting::Percentage:
            return "%";
        case tracy::PlotValueFormatting::Watt:
            return "W";
        case tracy::PlotValueFormatting::Number:
        default:
            return "";
    }
}

void emit_cpu_zone(
    tracy::Worker& worker,
    const tracy::ZoneEvent& ev,
    uint16_t depth,
    const InsightsTracyCallbacks* cb,
    void* ctx
) {
    const int64_t start = ev.Start();
    const int64_t end = worker.GetZoneEnd(ev);
    if (start >= 0 && end >= start && cb->on_cpu_zone) {
        const auto& srcloc = worker.GetSourceLocation(ev.SrcLoc());
        const char* name = safe_cstr(worker.GetZoneName(ev, srcloc));
        const char* function_name = srcloc.function.active ? safe_cstr(worker.GetString(srcloc.function)) : "";
        const char* file_name = srcloc.file.active ? safe_cstr(worker.GetString(srcloc.file)) : "";
        const char* text = "";
        if (worker.HasZoneExtra(ev)) {
            const auto& extra = worker.GetZoneExtra(ev);
            if (extra.text.Active()) {
                text = safe_cstr(worker.GetString(extra.text));
            }
        }
        cb->on_cpu_zone(
            ctx,
            start,
            end,
            depth,
            name,
            function_name,
            file_name,
            srcloc.line,
            text
        );
    }

    if (ev.HasChildren() && depth < 1024) {
        const auto& children = worker.GetZoneChildren(ev.Child());
        if (children.is_magic()) {
            const auto& vec = *reinterpret_cast<const tracy::Vector<tracy::ZoneEvent>*>(&children);
            for (const auto& child : vec) {
                emit_cpu_zone(worker, child, static_cast<uint16_t>(depth + 1), cb, ctx);
            }
        } else {
            for (const auto& child_ptr : children) {
                emit_cpu_zone(worker, *child_ptr, static_cast<uint16_t>(depth + 1), cb, ctx);
            }
        }
    }
}

void emit_gpu_zone(
    tracy::Worker& worker,
    const tracy::GpuEvent& ev,
    uint64_t cpu_tid,
    uint16_t depth,
    const InsightsTracyCallbacks* cb,
    void* ctx
) {
    const int64_t gpu_start = ev.GpuStart();
    const int64_t gpu_end = worker.GetZoneEnd(ev);
    if (gpu_start >= 0 && gpu_end >= gpu_start && cb->on_gpu_zone) {
        const auto& srcloc = worker.GetSourceLocation(ev.SrcLoc());
        const char* name = safe_cstr(worker.GetZoneName(ev));
        const char* function_name = srcloc.function.active ? safe_cstr(worker.GetString(srcloc.function)) : "";
        const char* file_name = srcloc.file.active ? safe_cstr(worker.GetString(srcloc.file)) : "";
        cb->on_gpu_zone(
            ctx,
            gpu_start,
            gpu_end,
            ev.CpuStart(),
            cpu_tid,
            depth,
            name,
            function_name,
            file_name,
            srcloc.line
        );
    }

    if (ev.Child() >= 0 && depth < 1024) {
        const auto& children = worker.GetGpuChildren(ev.Child());
        if (children.is_magic()) {
            const auto& vec = *reinterpret_cast<const tracy::Vector<tracy::GpuEvent>*>(&children);
            for (const auto& child : vec) {
                emit_gpu_zone(worker, child, cpu_tid, static_cast<uint16_t>(depth + 1), cb, ctx);
            }
        } else {
            for (const auto& child_ptr : children) {
                emit_gpu_zone(worker, *child_ptr, cpu_tid, static_cast<uint16_t>(depth + 1), cb, ctx);
            }
        }
    }
}

}  // namespace

extern "C" int32_t insights_tracy_parse_file(
    const char* path,
    const InsightsTracyCallbacks* cb,
    void* ctx,
    char* err_buf,
    size_t err_buf_len
) {
    if (!path || !cb) {
        write_error(err_buf, err_buf_len, "invalid null path or callback table");
        return 1;
    }

    try {
        std::unique_ptr<tracy::FileRead> reader(tracy::FileRead::Open(path));
        if (!reader) {
            write_error(err_buf, err_buf_len, "failed to open Tracy file");
            return 2;
        }

        tracy::Worker worker(*reader, tracy::EventType::All, false, false);

        if (cb->on_meta) {
            InsightsTracySessionMeta meta{};
            meta.capture_name = worker.GetCaptureName().c_str();
            meta.capture_program = worker.GetCaptureProgram().c_str();
            meta.host_info = worker.GetHostInfo().c_str();
            meta.pid = worker.GetPid();
            const auto* base_frames = worker.GetFramesBase();
            meta.first_time = (!worker.IsOnDemand()
                || (base_frames && worker.GetFrameCount(*base_frames) > 2))
                ? worker.GetFirstTime()
                : 0;
            meta.last_time = worker.GetLastTime();
            meta.trace_version = worker.GetTraceVersion();
            cb->on_meta(ctx, &meta);
        }

        if (cb->on_frame) {
            // Tracy's base set starts with "Tracy init" and, for on-demand
            // traces, "Missed frames". Neither represents an application frame.
            // A continuous interval needs the *next* mark to establish its end.
            auto emit_frames = [&](const tracy::FrameData* frames) {
                if (!frames || worker.GetFrameCount(*frames) == 0) return false;
                const bool base = frames->name == 0;
                const size_t first = base ? (worker.IsOnDemand() ? 2 : 1) : 0;
                const size_t count = frames->continuous
                    ? worker.GetFrameCount(*frames) - 1 : worker.GetFullFrameCount(*frames);
                const uint64_t offset = worker.GetFrameOffset();
                bool emitted = false;
                for (size_t i = first; i < count; ++i) {
                    const int64_t begin = worker.GetFrameBegin(*frames, i);
                    const int64_t end = worker.GetFrameEnd(*frames, i);
                    if (begin >= 0 && end > begin) {
                        const uint64_t number = base ? (offset ? i + offset - 1 : i) : i + 1;
                        cb->on_frame(ctx, number, begin, end);
                        emitted = true;
                    }
                }
                return emitted;
            };
            if (!emit_frames(worker.GetFramesBase())) {
                for (const auto* candidate : worker.GetFrames()) {
                    if (candidate != worker.GetFramesBase() && emit_frames(candidate)) break;
                }
            }
        }

        for (const auto* thread : worker.GetThreadData()) {
            if (!thread) {
                continue;
            }
            const auto& timeline = thread->timeline;
            if (timeline.empty()) {
                continue;
            }
            const char* thread_name = safe_cstr(worker.GetThreadName(thread->id));
            if (cb->on_cpu_thread_begin) {
                cb->on_cpu_thread_begin(ctx, thread->id, thread_name);
            }
            if (timeline.is_magic()) {
                const auto& vec = *reinterpret_cast<const tracy::Vector<tracy::ZoneEvent>*>(&timeline);
                for (const auto& ev : vec) {
                    emit_cpu_zone(worker, ev, 0, cb, ctx);
                }
            } else {
                for (const auto& ev_ptr : timeline) {
                    emit_cpu_zone(worker, *ev_ptr, 0, cb, ctx);
                }
            }
            if (cb->on_cpu_thread_end) {
                cb->on_cpu_thread_end(ctx);
            }
        }

        uint32_t gpu_idx = 0;
        for (const auto* gpu : worker.GetGpuData()) {
            if (!gpu) {
                ++gpu_idx;
                continue;
            }
            const char* name = gpu->name.Active() ? safe_cstr(worker.GetString(gpu->name)) : "";
            const char* backend = gpu_backend_label(gpu->type);
            if (cb->on_gpu_ctx_begin) {
                cb->on_gpu_ctx_begin(ctx, gpu_idx, name, backend);
            }
            for (const auto& entry : gpu->threadData) {
                const auto& timeline = entry.second.timeline;
                if (timeline.empty()) {
                    continue;
                }
                // OpenGL/D3D11 contexts store the owning CPU thread on `gpu->thread` and leave
                // `ev.Thread()` at 0; Vulkan/D3D12/OpenCL key `gpu->threadData` by uncompressed TID.
                const uint64_t cpu_tid = gpu->thread != 0 ? gpu->thread : entry.first;
                if (timeline.is_magic()) {
                    const auto& vec = *reinterpret_cast<const tracy::Vector<tracy::GpuEvent>*>(&timeline);
                    for (const auto& ev : vec) {
                        emit_gpu_zone(worker, ev, cpu_tid, 0, cb, ctx);
                    }
                } else {
                    for (const auto& ev_ptr : timeline) {
                        emit_gpu_zone(worker, *ev_ptr, cpu_tid, 0, cb, ctx);
                    }
                }
            }
            if (cb->on_gpu_ctx_end) {
                cb->on_gpu_ctx_end(ctx);
            }
            ++gpu_idx;
        }

        for (const auto* plot : worker.GetPlots()) {
            if (!plot || plot->data.empty()) {
                continue;
            }
            const char* name = safe_cstr(worker.GetString(plot->name));
            const char* unit = plot_unit_label(plot->format);
            if (cb->on_plot_begin) {
                cb->on_plot_begin(ctx, name, unit);
            }
            if (cb->on_plot_sample) {
                for (const auto& item : plot->data) {
                    cb->on_plot_sample(ctx, item.time.Val(), item.val);
                }
            }
            if (cb->on_plot_end) {
                cb->on_plot_end(ctx);
            }
        }

        return 0;
    } catch (const tracy::NotTracyDump&) {
        write_error(err_buf, err_buf_len, "file is not a valid Tracy dump");
        return 3;
    } catch (const tracy::FileReadError&) {
        write_error(err_buf, err_buf_len, "I/O error while reading Tracy dump");
        return 4;
    } catch (const tracy::UnsupportedVersion& e) {
        char buf[128];
        std::snprintf(buf, sizeof(buf), "unsupported Tracy file version %d", e.version);
        write_error(err_buf, err_buf_len, buf);
        return 5;
    } catch (const tracy::LegacyVersion& e) {
        char buf[128];
        std::snprintf(buf, sizeof(buf), "legacy Tracy file version %d is not supported", e.version);
        write_error(err_buf, err_buf_len, buf);
        return 6;
    } catch (const tracy::LoadFailure& e) {
        write_error(err_buf, err_buf_len, e.msg.c_str());
        return 7;
    } catch (const std::exception& e) {
        write_error(err_buf, err_buf_len, e.what());
        return 8;
    } catch (...) {
        write_error(err_buf, err_buf_len, "unknown C++ exception while reading Tracy dump");
        return 9;
    }
}

extern "C" int32_t insights_tracy_write_sample_file(
    const char* path,
    char* err_buf,
    size_t err_buf_len
) {
    if (!path) {
        write_error(err_buf, err_buf_len, "invalid null path");
        return 1;
    }

    try {
        std::vector<tracy::Worker::ImportEventTimeline> timeline = {
            {1001, 1000000, "Frame", "frame=0", false, "src/renderer.cpp", 42},
            {1001, 1100000, "ShadowPass", "cascades=4", false, "src/shadow.cpp", 88},
            {1001, 2300000, "ShadowPass", "", true, "src/shadow.cpp", 88},
            {1001, 2400000, "GBufferPass", "draws=128", false, "src/gbuffer.cpp", 115},
            {1001, 4100000, "GBufferPass", "", true, "src/gbuffer.cpp", 115},
            {1001, 4500000, "Frame", "", true, "src/renderer.cpp", 42},
            {1002, 1200000, "CullWorker", "chunks=64", false, "src/cull.cpp", 19},
            {1002, 2900000, "CullWorker", "", true, "src/cull.cpp", 19},
        };
        std::vector<tracy::Worker::ImportEventMessages> messages;
        std::vector<tracy::Worker::ImportEventPlots> plots = {
            {
                "DrawCalls",
                tracy::PlotValueFormatting::Number,
                {{1000000, 96.0}, {2400000, 128.0}, {4500000, 144.0}},
            },
            {
                "VRAM Usage",
                tracy::PlotValueFormatting::Memory,
                {{1000000, 536870912.0}, {4500000, 541065216.0}},
            },
        };
        std::unordered_map<uint64_t, std::string> thread_names = {
            {1001, "MainThread"},
            {1002, "WorkerThread"},
        };

        tracy::Worker worker(
            "echo-sample-capture",
            "EchoEngine",
            timeline,
            messages,
            plots,
            thread_names
        );

        std::unique_ptr<tracy::FileWrite> writer(
            tracy::FileWrite::Open(path, tracy::FileCompression::Zstd, 1, 1)
        );
        if (!writer) {
            write_error(err_buf, err_buf_len, "failed to create sample Tracy file");
            return 2;
        }
        worker.Write(*writer, false);
        writer->Finish();
        return 0;
    } catch (const std::exception& e) {
        write_error(err_buf, err_buf_len, e.what());
        return 3;
    } catch (...) {
        write_error(err_buf, err_buf_len, "unknown C++ exception while writing sample Tracy file");
        return 4;
    }
}
