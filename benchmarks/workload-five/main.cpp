#include <algorithm>
#include <charconv>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <iostream>
#include <string>
#include <string_view>
#include <system_error>
#include <unordered_map>

struct Totals {
    std::int64_t requests = 0, client_errors = 0, server_errors = 0;
    std::int64_t bytes = 0, micros = 0;
    std::int32_t peak_micros = 0;
};

static bool parse_int(std::string_view field, std::int32_t& value) {
    // Unlike Rust's i32 parser, from_chars does not accept a leading plus.
    if (field.starts_with('+')) {
        field.remove_prefix(1);
        if (field.starts_with('-')) return false;
    }
    const auto end = field.data() + field.size();
    const auto result = std::from_chars(field.data(), end, value);
    return result.ec == std::errc{} && result.ptr == end;
}

int main(int argc, char** argv) {
    if (argc > 1 && std::string_view(argv[1]) == "--empty") return 0;

    std::ios::sync_with_stdio(false);
    std::cin.tie(nullptr);
    std::unordered_map<std::string, Totals> routes;
#ifdef USE_POSIX_GETLINE
    struct Line {
        char* data = nullptr;
        std::size_t capacity = 0;
        ~Line() { std::free(data); }
    } line;
    for (;;) {
        const auto length = ::getline(&line.data, &line.capacity, stdin);
        if (length < 0) {
            if (std::ferror(stdin) || !std::feof(stdin)) return 1;
            break;
        }
        std::string_view rest(line.data, static_cast<std::size_t>(length));
        if (rest.ends_with('\n')) rest.remove_suffix(1);
#else
    std::string line;
    while (std::getline(std::cin, line)) {
        std::string_view rest(line);
#endif
        if (rest.ends_with('\r')) rest.remove_suffix(1);

        const auto tab = rest.find('\t');
        if (tab == rest.npos) return 2;
        const auto route = rest.substr(0, tab);
        rest.remove_prefix(tab + 1);

        std::int32_t status, bytes, micros;
        const auto take_int = [&rest](std::int32_t& value) {
            const auto end = rest.find('\t');
            if (end == rest.npos || !parse_int(rest.substr(0, end), value)) return false;
            rest.remove_prefix(end + 1);
            return true;
        };
        if (!take_int(status) || !take_int(bytes) || !parse_int(rest, micros)) return 2;

        auto& row = routes[std::string(route)];
        ++row.requests;
        if (status >= 500) ++row.server_errors;
        else if (status >= 400) ++row.client_errors;
        row.bytes += bytes;
        row.micros += micros;
        row.peak_micros = std::max(row.peak_micros, micros);
    }
#ifndef USE_POSIX_GETLINE
    if (std::cin.bad() || !std::cin.eof()) return 1;
#endif

    for (const auto& [route, row] : routes) {
        std::cout << route << '\t' << row.requests << '\t' << row.client_errors << '\t'
                  << row.server_errors << '\t' << row.bytes << '\t' << row.micros << '\t'
                  << row.peak_micros << '\n';
    }
    return std::cout.flush() ? 0 : 1;
}
