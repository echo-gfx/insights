#ifndef INSIGHTS_TRACY_PPQSORT_STUB_H
#define INSIGHTS_TRACY_PPQSORT_STUB_H

/*
 * Lightweight header shim that routes upstream Tracy's `ppqsort::sort(...)`
 * calls to Tracy's bundled single-threaded `tracy_pdqsort.h`, keeping
 * `third_party/tracy` unmodified without requiring an extra C++ dependency.
 */

#include "tracy_pdqsort.h"

namespace ppqsort {

namespace execution {
struct Par {};
inline constexpr Par par{};
}  // namespace execution

template <typename Exec, typename Iter>
inline void sort(Exec, Iter first, Iter last) {
    tracy::pdqsort_branchless(first, last);
}

template <typename Exec, typename Iter, typename Compare>
inline void sort(Exec, Iter first, Iter last, Compare comp) {
    tracy::pdqsort_branchless(first, last, comp);
}

}  // namespace ppqsort

#endif
