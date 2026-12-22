#include <atomic>
#include <chrono>
#include <csignal>
#include <iostream>
#include <fstream>
#include <memory>
#include <stdexcept>
#include <string>
#include <string_view>
#include <thread>
#include <vector>
#include <variant>
#include <unistd.h>
#include <pqrs/karabiner/driverkit/virtual_hid_device_driver.hpp>
#include <pqrs/karabiner/driverkit/virtual_hid_device_service.hpp>
#include <pqrs/osx/autorelease_pool.hpp>

namespace service = pqrs::karabiner::driverkit::virtual_hid_device_service;
namespace hid = pqrs::karabiner::driverkit::virtual_hid_device_driver::hid_report;
using namespace std::chrono_literals;
using Report = hid::keyboard_input;
using FnReport = hid::apple_vendor_top_case_input;

volatile std::sig_atomic_t interrupted = 0;

struct Step {
    std::variant<Report, FnReport> report;
    std::chrono::milliseconds dwell;
};

void append_key(std::vector<Step>& steps, uint16_t usage,
                std::chrono::milliseconds hold, std::chrono::milliseconds after) {
    Report down;
    down.keys.insert(usage);
    steps.push_back({down, hold});
    steps.push_back({Report{}, after});
}

void append_toggle(std::vector<Step>& steps, std::string_view key,
                   std::chrono::milliseconds after) {
    if (key == "caps") {
        append_key(steps, 0x39, 100ms, after);
    } else if (key == "lang1") {
        append_key(steps, 0x90, 30ms, after);
    } else if (key == "ctrl-space") {
        Report ctrl;
        ctrl.modifiers.insert(hid::modifier::left_control);
        auto chord = ctrl;
        chord.keys.insert(0x2c);
        steps.push_back({ctrl, 10ms});
        steps.push_back({chord, 30ms});
        steps.push_back({ctrl, 10ms});
        steps.push_back({Report{}, after});
    } else if (key == "fn-f19") {
        FnReport fn;
        fn.keys.insert(0x03);
        steps.push_back({fn, 20ms});
        append_key(steps, 0x6e, 35ms, 20ms);
        steps.push_back({FnReport{}, after});
    } else if (key == "f19") {
        append_key(steps, 0x6e, 35ms, after);
    } else if (key == "right-command") {
        Report modifier;
        modifier.modifiers.insert(hid::modifier::right_command);
        steps.push_back({modifier, 35ms});
        steps.push_back({Report{}, after});
    } else {
        throw std::invalid_argument("unknown switch key: " + std::string(key));
    }
}

std::vector<Step> make_sequence(std::string_view key, int rounds,
                                std::chrono::milliseconds gap) {
    std::vector<Step> steps;
    for (int i = 0; i < rounds; ++i) {
        append_toggle(steps, key, gap); // ABC -> Korean
        for (uint16_t usage : {0x15, 0x0e, 0x16, 0x0e}) { // rksk
            append_key(steps, usage, 25ms, 20ms);
        }
        append_toggle(steps, key, gap); // Korean -> ABC
        for (uint16_t usage : {0x04, 0x05, 0x06}) { // abc
            append_key(steps, usage, 25ms, 20ms);
        }
    }
    steps.push_back({Report{}, 150ms});
    return steps;
}

void print_steps(const std::vector<Step>& steps) {
    for (const auto& step : steps) {
        if (const auto* report = std::get_if<Report>(&step.report)) {
            std::cout << "mods=" << unsigned(report->modifiers.get_raw_value()) << " keys=";
            for (const auto usage : report->keys.get_raw_value()) {
                if (usage) std::cout << std::hex << usage << " " << std::dec;
            }
        } else {
            std::cout << "top_case keys=";
            for (const auto usage : std::get<FnReport>(step.report).keys.get_raw_value()) {
                if (usage) std::cout << std::hex << usage << " " << std::dec;
            }
        }
        std::cout << " wait_ms=" << step.dwell.count() << "\n";
    }
}

bool wait_for(std::chrono::milliseconds duration) {
    auto deadline = std::chrono::steady_clock::now() + duration;
    while (!interrupted && std::chrono::steady_clock::now() < deadline)
        std::this_thread::sleep_for(5ms);
    return !interrupted;
}

struct Arm {
    std::string id;
    std::string mode;
    int rounds = 0;
    int gap = 0;
    long long deadline_ms = 0;
};

Arm read_arm() {
    Arm value;
    std::ifstream file("test-arm.txt");
    if (!(file >> value.id >> value.mode >> value.rounds >> value.gap >> value.deadline_ms)) return {};
    return value;
}

bool fresh(const Arm& arm) {
    const auto now = std::chrono::duration_cast<std::chrono::milliseconds>(
        std::chrono::system_clock::now().time_since_epoch()).count();
    return arm.deadline_ms >= now && arm.deadline_ms <= now + 1000;
}

int run_session(service::client& client, const std::atomic<bool>& ready, const std::atomic<bool>& lost) {
    const auto deadline = std::chrono::steady_clock::now() + 10min;
    std::string last_id;
    unsigned count = 0;
    std::cout << "SESSION_READY: waiting for explicit focused test requests\n" << std::flush;
    while (!interrupted && ready && !lost && std::chrono::steady_clock::now() < deadline && count < 60) {
        auto arm = read_arm();
        if (arm.mode == "stop") break;
        if (arm.id.empty() || arm.id == last_id || !fresh(arm)) {
            wait_for(50ms);
            continue;
        }
        last_id = arm.id;
        if (arm.rounds < 1 || arm.rounds > 25 || arm.gap < 0 || arm.gap > 500) continue;
        std::vector<Step> steps;
        try {
            steps = make_sequence(arm.mode, arm.rounds, std::chrono::milliseconds(arm.gap));
        } catch (const std::invalid_argument&) { continue; }
        ++count;
        std::cout << "CASE " << arm.id << " " << arm.mode << " rounds=" << arm.rounds << " gap=" << arm.gap << "\n" << std::flush;
        bool complete = true;
        for (const auto& step : steps) {
            auto current = read_arm();
            if (!ready || lost || interrupted || current.id != arm.id || !fresh(current)) {
                complete = false;
                break;
            }
            std::visit([&](const auto& report){ client.async_post_report(report); }, step.report);
            if (!wait_for(step.dwell)) { complete = false; break; }
        }
        if (ready) { client.async_post_report(Report{}); client.async_post_report(FnReport{}); }
        std::cout << (complete ? "CASE_COMPLETE " : "CASE_ABORTED ") << arm.id << "\n" << std::flush;
    }
    return lost || interrupted ? 4 : 0;
}

int run_device(const std::vector<Step>& steps, bool probe, bool session = false) {
    if (geteuid() != 0) {
        std::cerr << "This client requires root to reach the installed driver daemon.\n";
        return 3;
    }
    pqrs::dispatcher::extra::initialize_shared_dispatcher(
        pqrs::osx::autorelease_pool::execute_with_autorelease_pool);
    int result = 1;
    {
        std::atomic<bool> ready{false};
        std::atomic<bool> lost{false};
        std::atomic<bool> ever_ready{false};
        auto client = std::make_unique<service::client>();
        client->connected.connect([&] {
            std::cout << "CONNECTED\n" << std::flush;
            service::virtual_hid_keyboard_parameters parameters;
            parameters.set_country_code(pqrs::hid::country_code::us);
            client->async_virtual_hid_keyboard_initialize(parameters);
        });
        client->connect_failed.connect([](const auto& error) {
            std::cerr << "CONNECT_FAILED " << error.message() << "\n";
        });
        client->closed.connect([&] {
            ready = false;
            if (ever_ready) lost = true;
            std::cerr << "CLOSED\n";
        });
        client->driver_version_mismatched.connect([&](bool mismatch) {
            if (mismatch) {
                std::cerr << "DRIVER_VERSION_MISMATCH\n";
                lost = true;
            }
        });
        client->virtual_hid_keyboard_ready.connect([&](bool state) {
            if (state) ever_ready = true;
            else if (ever_ready) lost = true;
            ready = state;
            std::cout << "KEYBOARD_READY " << state << "\n" << std::flush;
        });
        client->async_start();
        auto deadline = std::chrono::steady_clock::now() + 12s;
        while (!ready && !lost && !interrupted && std::chrono::steady_clock::now() < deadline)
            wait_for(50ms);
        if (ready && !lost && !interrupted) {
            if (session) {
                result = run_session(*client, ready, lost);
            } else if (probe) {
                std::cout << "PROBE_READY: no non-empty reports sent\n" << std::flush;
                result = 0;
            } else {
                std::cout << "READY: focus the dedicated test field now. Input starts in 8 seconds.\n" << std::flush;
                if (wait_for(8s) && !lost && ready) {
                    result = 0;
                    for (const auto& step : steps) {
                        if (!ready || lost || interrupted) { result = 4; break; }
                        std::visit([&](const auto& report){ client->async_post_report(report); }, step.report);
                        if (!wait_for(step.dwell)) { result = 4; break; }
                    }
                    if (lost || !ready) result = 4;
                    if (result == 0) std::cout << "REPORT_SEQUENCE_COMPLETE\n";
                }
            }
        } else {
            std::cerr << "NOT_READY: no non-empty reports sent\n";
        }
        if (ready) {
            client->async_post_report(Report{});
            client->async_post_report(FnReport{});
            std::this_thread::sleep_for(200ms);
        }
        client->async_virtual_hid_keyboard_terminate();
        std::this_thread::sleep_for(250ms);
        client->async_stop();
        std::this_thread::sleep_for(100ms);
        client.reset();
    }
    pqrs::dispatcher::extra::terminate_shared_dispatcher();
    return result;
}

int main(int argc, char** argv) {
    std::signal(SIGINT, [](int) { interrupted = 1; });
    std::signal(SIGTERM, [](int) { interrupted = 1; });
    try {
        if (argc == 2 && std::string_view(argv[1]) == "session") return run_device({}, false, true);
        if (argc == 2 && std::string_view(argv[1]) == "probe") return run_device({}, true);
        if (argc == 5 && (std::string_view(argv[1]) == "dry-run" || std::string_view(argv[1]) == "type")) {
            int rounds = std::stoi(argv[3]);
            int gap = std::stoi(argv[4]);
            if (rounds < 1 || rounds > 50 || gap < 0 || gap > 500) throw std::invalid_argument("rounds 1–50, gap_ms 0–500");
            auto sequence = make_sequence(argv[2], rounds, std::chrono::milliseconds(gap));
            if (std::string_view(argv[1]) == "dry-run") {
                print_steps(sequence);
                return 0;
            }
            return run_device(sequence, false);
        }
        if (argc == 4 && (std::string_view(argv[1]) == "dry-hold" || std::string_view(argv[1]) == "hold")) {
            int seconds = std::stoi(argv[3]);
            if (seconds < 1 || seconds > 10) throw std::invalid_argument("hold seconds 1–10");
            Report held;
            if (std::string_view(argv[2]) == "command") {
                held.modifiers.insert(hid::modifier::left_command);
            } else if (std::string_view(argv[2]) == "shift") {
                held.modifiers.insert(hid::modifier::left_shift);
            } else if (std::string_view(argv[2]) == "option") {
                held.modifiers.insert(hid::modifier::left_option);
            } else {
                throw std::invalid_argument("modifier must be command, shift, or option");
            }
            std::vector<Step> steps{{held, std::chrono::seconds(seconds)}, {Report{}, 150ms}};
            if (std::string_view(argv[1]) == "dry-hold") {
                print_steps(steps);
                return 0;
            }
            return run_device(steps, false);
        }
        std::cerr << "usage: vhid-poc probe | (dry-run|type) (caps|ctrl-space|lang1|right-command|f19|fn-f19) rounds gap_ms | (dry-hold|hold) (command|shift|option) seconds\n";
        return 2;
    } catch (const std::exception& e) {
        std::cerr << e.what() << "\n";
        return 2;
    }
}
