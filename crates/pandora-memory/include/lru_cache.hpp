#pragma once

#include <string>
#include <unordered_map>
#include <list>
#include <memory>
#include <chrono>

namespace pandora {

struct CachedNode {
    std::string id;
    std::string data;
    double temperature;
    uint64_t last_accessed;
    size_t access_count;
};

class LRUCache {
public:
    LRUCache(size_t capacity = 1000);
    
    bool get(const std::string& key, CachedNode& node);
    void put(const std::string& key, const CachedNode& node);
    void evict_expired();
    
    size_t size() const;
    size_t capacity() const;
    
private:
    // Most recently used first. An entry keeps the key it is stored under, which is
    // not necessarily the node's id, so eviction can drop the matching map slot.
    struct Entry {
        std::string key;
        CachedNode node;
    };

    void decay_temperature();
    
    size_t capacity_;
    std::unordered_map<std::string, std::list<Entry>::iterator> cache_map_;
    std::list<Entry> lru_list_;
};

}
