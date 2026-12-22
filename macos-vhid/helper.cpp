// Local, single-user Virtual HID keyboard bridge. Protocol v1 is documented in README.md.
#include <array>
#include <atomic>
#include <chrono>
#include <csignal>
#include <cstring>
#include <iostream>
#include <memory>
#include <stdexcept>
#include <string>
#include <thread>
#include <poll.h>
#include <fcntl.h>
#include <sys/file.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <unistd.h>
#include <pqrs/karabiner/driverkit/virtual_hid_device_driver.hpp>
#include <pqrs/karabiner/driverkit/virtual_hid_device_service.hpp>
#include <pqrs/osx/autorelease_pool.hpp>

namespace service = pqrs::karabiner::driverkit::virtual_hid_device_service;
namespace hid = pqrs::karabiner::driverkit::virtual_hid_device_driver::hid_report;
using namespace std::chrono_literals;
constexpr char socket_path[] = "/var/run/keystitch-vhid.sock";
constexpr char lock_path[] = "/var/run/keystitch-vhid.lock";
constexpr uint8_t protocol = 1;
using Frame = std::array<uint8_t, 35>;
volatile std::sig_atomic_t stopping = 0;

void signal_stop(int) { stopping = 1; }

struct Reports {
    hid::keyboard_input keyboard;
    hid::apple_vendor_top_case_input fn;
};

bool decode(const Frame& frame, Reports& reports) {
    if (frame[0] != protocol || frame[2] > 1) return false;
    std::array<bool, 256> seen{};
    for (int bit = 0; bit < 8; ++bit) {
        if (frame[1] & (1 << bit)) reports.keyboard.modifiers.insert(static_cast<hid::modifier>(1 << bit));
    }
    if (frame[2]) reports.fn.keys.insert(0x03);
    for (size_t i = 3; i < frame.size(); ++i) {
        const auto key = frame[i];
        if (!key) continue;
        if (key < 4 || key >= 0xe0 || seen[key]) return false;
        seen[key] = true;
        reports.keyboard.keys.insert(key);
    }
    return true;
}

struct FD {
    int value;
    explicit FD(int fd):value(fd) { if (fd < 0) throw std::runtime_error(std::strerror(errno)); }
    ~FD() { close(value); }
    FD(const FD&) = delete;
    FD& operator=(const FD&) = delete;
};
struct SocketPath {
    bool owned = false;
    ~SocketPath() { if (owned) unlink(socket_path); }
};

// The root-owned directory protects the name. The lock serializes our own
// instances; the connect check also protects an older foreground helper.
void remove_stale_socket(uid_t uid) {
    struct stat st{};
    if (lstat(socket_path,&st)!=0) {
        if (errno==ENOENT) return;
        throw std::runtime_error(std::strerror(errno));
    }
    if (!S_ISSOCK(st.st_mode) || (st.st_uid!=0 && st.st_uid!=uid))
        throw std::runtime_error("Unexpected helper socket owner or type");
    FD probe(socket(AF_UNIX,SOCK_STREAM,0));
    if (fcntl(probe.value,F_SETFL,O_NONBLOCK)!=0) throw std::runtime_error(std::strerror(errno));
    sockaddr_un addr{}; addr.sun_family=AF_UNIX; std::strcpy(addr.sun_path,socket_path);
    if (connect(probe.value,reinterpret_cast<sockaddr*>(&addr),sizeof(addr))==0)
        throw std::runtime_error("Another Virtual HID helper is listening");
    if (errno!=ECONNREFUSED && errno!=ENOENT) throw std::runtime_error(std::strerror(errno));
    if (unlink(socket_path)!=0 && errno!=ENOENT) throw std::runtime_error(std::strerror(errno));
}

bool send_ack(int fd) { return send(fd, &protocol, 1, 0) == 1; }

class Device {
public:
    std::atomic<bool> ready{false}, lost{false}, ever_ready{false};
    std::unique_ptr<service::client> client;
    Reports last;

    Device() {
        pqrs::dispatcher::extra::initialize_shared_dispatcher(pqrs::osx::autorelease_pool::execute_with_autorelease_pool);
        client = std::make_unique<service::client>();
        client->connected.connect([this] {
            service::virtual_hid_keyboard_parameters params;
            params.set_country_code(pqrs::hid::country_code::us);
            client->async_virtual_hid_keyboard_initialize(params);
        });
        client->closed.connect([this] { ready = false; if (ever_ready) lost = true; });
        client->driver_version_mismatched.connect([this](bool mismatch) { if (mismatch) lost = true; });
        client->virtual_hid_keyboard_ready.connect([this](bool state) {
            if (state) ever_ready = true;
            else if (ever_ready) lost = true;
            ready = state;
        });
        client->async_start();
    }
    bool wait_ready() {
        const auto deadline = std::chrono::steady_clock::now()+12s;
        while (!ready && !lost && !stopping && std::chrono::steady_clock::now()<deadline)
            std::this_thread::sleep_for(25ms);
        return ready && !lost && !stopping;
    }
    void post(const Reports& next) {
        // When both change, press Fn before the keyboard and release Fn after it.
        if (last.fn != next.fn && !next.fn.keys.empty()) client->async_post_report(next.fn);
        if (last.keyboard != next.keyboard) client->async_post_report(next.keyboard);
        if (last.fn != next.fn && next.fn.keys.empty()) client->async_post_report(next.fn);
        last = next;
    }
    ~Device() {
        if (ready) {
            client->async_post_report(hid::keyboard_input{});
            client->async_post_report(hid::apple_vendor_top_case_input{});
            std::this_thread::sleep_for(100ms);
        }
        client->async_virtual_hid_keyboard_terminate();
        std::this_thread::sleep_for(200ms);
        client->async_stop();
        std::this_thread::sleep_for(100ms);
        client.reset();
        pqrs::dispatcher::extra::terminate_shared_dispatcher();
    }
};

int serve(int fd) {
    Device device;
    if (!device.wait_ready() || !send_ack(fd)) { std::cerr << "Virtual HID driver unavailable\n"; return 1; }
    Frame frame{};
    size_t offset = 0;
    auto partial_since = std::chrono::steady_clock::now();
    while (!stopping && device.ready && !device.lost) {
        pollfd p{fd,POLLIN,0};
        const int result = poll(&p,1,100);
        if (result < 0) { if (errno == EINTR) continue; return 1; }
        if (offset && std::chrono::steady_clock::now()-partial_since > 2s) return 1;
        if (result == 0) continue;
        if (!(p.revents & POLLIN)) break;
        const auto count = recv(fd,frame.data()+offset,frame.size()-offset,0);
        if (count <= 0) break;
        if (offset == 0) partial_since = std::chrono::steady_clock::now();
        offset += static_cast<size_t>(count);
        if (offset != frame.size()) continue;
        Reports reports;
        if (!decode(frame,reports)) { std::cerr << "Invalid report\n"; return 1; }
        device.post(reports);
        // ACK means accepted by the local dispatcher, not an IME commit or hardware acknowledgement.
        if (!send_ack(fd)) break;
        offset = 0;
    }
    return device.lost || offset ? 1 : 0;
}

int self_test() {
    Frame frame{}; frame[0]=protocol; frame[1]=8; frame[2]=1; frame[3]=0x6e;
    Reports reports;
    if (!decode(frame,reports) || reports.keyboard.modifiers.get_raw_value()!=8 ||
        !reports.keyboard.keys.exists(0x6e) || !reports.fn.keys.exists(3)) return 1;
    frame[4]=0x6e; Reports duplicate;
    if (decode(frame,duplicate)) return 1;
    frame[4]=0; frame[2]=2; Reports invalid;
    if (decode(frame,invalid)) return 1;
    frame={}; frame[0]=protocol; Reports empty;
    return decode(frame,empty) && empty.keyboard.keys.empty() && empty.fn.keys.empty() ? 0 : 1;
}

int main(int argc,char** argv) {
    if (argc==2 && std::string(argv[1])=="--self-test") return self_test();
    const bool persistent = argc==3 && std::string(argv[1])=="--persistent";
    if ((argc!=2 && !persistent) || geteuid()!=0) { std::cerr << "Run as root: helper [--persistent] <authorized numeric UID>\n"; return 2; }
    try {
        const char* uid_arg=argv[persistent ? 2 : 1];
        size_t consumed=0;
        const auto number=std::stoul(uid_arg,&consumed);
        if (consumed!=std::strlen(uid_arg) || number==0 || number>UINT32_MAX) throw std::runtime_error("Invalid UID");
        const auto uid=static_cast<uid_t>(number);
        std::signal(SIGINT,signal_stop); std::signal(SIGTERM,signal_stop); std::signal(SIGPIPE,SIG_IGN);
        umask(0077);
        FD lock(open(lock_path,O_RDWR|O_CREAT|O_NOFOLLOW|O_CLOEXEC,0600));
        struct stat lock_stat{};
        if (fstat(lock.value,&lock_stat)!=0 || !S_ISREG(lock_stat.st_mode) || lock_stat.st_uid!=0 || (lock_stat.st_mode&0077)!=0)
            throw std::runtime_error("Invalid helper lock file");
        if (flock(lock.value,LOCK_EX|LOCK_NB)!=0) throw std::runtime_error("Another helper owns the lock");
        remove_stale_socket(uid);
        FD server(socket(AF_UNIX,SOCK_STREAM,0));
        sockaddr_un addr{}; addr.sun_family=AF_UNIX; std::strcpy(addr.sun_path,socket_path);
        SocketPath path;
        // Only a confirmed stale socket has been removed under the lock.
        if (bind(server.value,reinterpret_cast<sockaddr*>(&addr),sizeof(addr))<0) throw std::runtime_error(std::strerror(errno));
        path.owned=true;
        if (chown(socket_path,uid,0)!=0 || chmod(socket_path,0600)!=0 || listen(server.value,1)!=0) throw std::runtime_error(std::strerror(errno));
        std::cout << "Listening for UID " << uid << "\n" << std::flush;
        while (!stopping) {
            pollfd p{server.value,POLLIN,0};
            int r=poll(&p,1,100); if (r<0 && errno!=EINTR) return 1; if (r<=0) continue;
            const int accepted=accept(server.value,nullptr,nullptr);
            if (accepted<0 && errno==EINTR) continue;
            FD peer(accepted);
            uid_t actual; gid_t group;
            if (getpeereid(peer.value,&actual,&group)!=0 || actual!=uid) continue;
            const timeval send_timeout{2,0};
            if (setsockopt(peer.value,SOL_SOCKET,SO_SNDTIMEO,&send_timeout,sizeof(send_timeout))!=0) return 1;
            // Each client receives a fresh device. The destructor releases every
            // report before the next authenticated session is accepted.
            const int result=serve(peer.value);
            if (!persistent) return result;
            if (result!=0) std::cerr << "Virtual HID session ended; waiting for new connection\n";
        }
        return 0;
    } catch (const std::exception& e) { std::cerr << e.what() << '\n'; return 1; }
}
