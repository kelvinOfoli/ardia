#include <cstdio>
#include <string>
#include <utility>
#include <vector>

#include "chrome/browser/ardia/ac_engine.h"
#include "chrome/browser/ardia/ac_storage_clears.h"
#include "site_storage_tasks.h"

void ac_local_storage_write(ardia::Call& call);
void ac_browsing_data_clear(ardia::Call& call);
void ac_registrable_domains(ardia::Call& call);

namespace {

int failures = 0;

void Expect(bool ok, const std::string& scenario, const std::string& what) {
  if (!ok) {
    ++failures;
    std::printf("FAIL %s: %s\n", scenario.c_str(), what.c_str());
  }
}

base::ListValue Pairs(int count, const std::string& prefix) {
  base::ListValue set;
  for (int i = 0; i < count; ++i) {
    set.Append(base::ListValue().Append(prefix + std::to_string(i)).Append(std::string("v")));
  }
  return set;
}

blink::mojom::StorageArea& AreaOf(Profile& profile, const std::string& origin) {
  auto& area = profile.partition.local_storage.areas[origin];
  if (!area) area = std::make_shared<blink::mojom::StorageArea>();
  return *area;
}

void Write(Profile& profile, const std::string& origin, base::ListValue set, ardia::Outcome* outcome) {
  ardia::Call call(&profile, base::DictValue().Set("origin", origin).Set("set", std::move(set)), outcome);
  ac_local_storage_write(call);
}

void ClearBrowsingData(Profile& profile, const char* type, ardia::Outcome* outcome) {
  ardia::Call call(&profile, base::DictValue().Set("types", base::ListValue().Append(std::string(type))), outcome);
  ac_browsing_data_clear(call);
}

void AWriteWithNoClearLandsWhole() {
  const std::string scenario = "a carry with no clear";
  Profile profile;
  ardia::Outcome outcome;
  Write(profile, "https://example.com", Pairs(5, "k"), &outcome);
  test::RunAll();
  Expect(outcome.ok && outcome.result.FindInt("written") == 5, scenario, "all five written");
  Expect(!outcome.result.FindBool("stoppedByClear"), scenario, "not stopped");
  Expect(AreaOf(profile, "https://example.com").items.size() == 5, scenario, "five items stored");
}

void ClearBrowsingDataStopsARunningWrite() {
  const std::string scenario = "Clear Browsing Data while a carry is writing";
  Profile profile;
  blink::mojom::StorageArea& area = AreaOf(profile, "https://example.com");
  ardia::Outcome cleared;
  area.after_put = [&] {
    if (area.puts == 2) ClearBrowsingData(profile, "siteData", &cleared);
  };
  ardia::Outcome outcome;
  Write(profile, "https://example.com", Pairs(6, "k"), &outcome);
  test::RunAll();
  Expect(cleared.ok, scenario, "the clear finished");
  Expect(outcome.ok, scenario, "the write answered");
  Expect(outcome.result.FindBool("stoppedByClear") == true, scenario, "the write says a clear stopped it");
  Expect(outcome.result.FindInt("written") == 2, scenario,
         "only the writes that landed before the clear count, counted " +
             std::to_string(outcome.result.FindInt("written").value_or(-1)));
  Expect(area.items.empty(), scenario,
         "nothing the carry wrote outlives the clear, " + std::to_string(area.items.size()) + " left");
  Expect(area.puts == 2, scenario, "no put after the clear, " + std::to_string(area.puts) + " puts");
}

void APutAlreadySentWhenTheClearRunsIsTheLast() {
  const std::string scenario = "a put already on its way when Clear Browsing Data runs";
  Profile profile;
  blink::mojom::StorageArea& area = AreaOf(profile, "https://example.com");
  ardia::Outcome cleared;
  area.after_put = [&] {
    if (area.puts == 1) test::Post([&] { ClearBrowsingData(profile, "siteData", &cleared); });
  };
  ardia::Outcome outcome;
  Write(profile, "https://example.com", Pairs(5, "k"), &outcome);
  test::RunAll();
  Expect(cleared.ok, scenario, "the clear finished");
  Expect(area.puts == 2, scenario, "the put on its way lands, nothing after it, " + std::to_string(area.puts));
  Expect(outcome.result.FindBool("stoppedByClear") == true, scenario, "the write says a clear stopped it");
  Expect(area.items.size() == 1, scenario,
         "only that put can outlive the clear, " + std::to_string(area.items.size()) + " left");
}

void APageWriteAfterTheClearIsKept() {
  const std::string scenario = "a page saves a value after the clear, while a stopped carry winds down";
  Profile profile;
  blink::mojom::StorageArea& area = AreaOf(profile, "https://example.com");
  ardia::Outcome cleared;
  area.after_put = [&] {
    if (area.puts == 1) {
      ClearBrowsingData(profile, "siteData", &cleared);
      area.items[{1, 'k', '0'}] = {1, 'p'};
    }
  };
  ardia::Outcome outcome;
  Write(profile, "https://example.com", Pairs(3, "k"), &outcome);
  test::RunAll();
  auto kept = area.items.find({1, 'k', '0'});
  Expect(kept != area.items.end() && kept->second == std::vector<uint8_t>{1, 'p'}, scenario,
         "the page's value is still there");
}

void ClearingOnlyHistoryLeavesAWriteRunning() {
  const std::string scenario = "clearing only history while a carry is writing";
  Profile profile;
  blink::mojom::StorageArea& area = AreaOf(profile, "https://example.com");
  ardia::Outcome cleared;
  area.after_put = [&] {
    if (area.puts == 2) ClearBrowsingData(profile, "history", &cleared);
  };
  ardia::Outcome outcome;
  Write(profile, "https://example.com", Pairs(4, "k"), &outcome);
  test::RunAll();
  Expect(outcome.result.FindInt("written") == 4, scenario, "all four written");
  Expect(area.items.size() == 4, scenario, "four items stored");
}

void ASiteClearStopsOnlyThatSite() {
  const std::string scenario = "clearing one site's data while two carries write";
  Profile profile;
  blink::mojom::StorageArea& mine = AreaOf(profile, "https://app.example.com");
  blink::mojom::StorageArea& other = AreaOf(profile, "https://other.net");
  mine.after_put = [&] {
    if (mine.puts == 1) {
      ardia::StateFor<ardia::StorageClears>(&profile).ClearedSite("example.com");
      profile.partition.local_storage.WipeOrigin("https://app.example.com");
    }
  };
  ardia::Outcome stopped;
  ardia::Outcome kept;
  Write(profile, "https://app.example.com", Pairs(3, "k"), &stopped);
  Write(profile, "https://other.net", Pairs(3, "k"), &kept);
  test::RunAll();
  Expect(stopped.result.FindBool("stoppedByClear") == true, scenario, "the cleared site's carry stops");
  Expect(mine.items.empty(), scenario, "the cleared site keeps nothing");
  Expect(kept.result.FindInt("written") == 3 && !kept.result.FindBool("stoppedByClear"), scenario,
         "the other site's carry finishes");
  Expect(other.items.size() == 3, scenario, "the other site keeps its three items");
}

void AWriteAfterAClearIsNotStopped() {
  const std::string scenario = "a carry that starts after a clear";
  Profile profile;
  ardia::Outcome cleared;
  ClearBrowsingData(profile, "siteData", &cleared);
  test::RunAll();
  ardia::Outcome outcome;
  Write(profile, "https://example.com", Pairs(2, "k"), &outcome);
  test::RunAll();
  Expect(outcome.result.FindInt("written") == 2 && !outcome.result.FindBool("stoppedByClear"), scenario,
         "it writes everything");
}

void AClosedProfileStopsTheWrite() {
  const std::string scenario = "the profile closes while a carry writes";
  ardia::Outcome outcome;
  auto profile = std::make_unique<Profile>();
  std::shared_ptr<blink::mojom::StorageArea> area = profile->partition.local_storage.areas["https://example.com"] =
      std::make_shared<blink::mojom::StorageArea>();
  bool closed = false;
  area->after_put = [&] {
    if (area->puts == 1 && !closed) {
      closed = true;
      test::Post([&] { profile.reset(); });
    }
  };
  Write(*profile, "https://example.com", Pairs(4, "k"), &outcome);
  test::RunOne();
  test::RunOne();
  test::RunAll();
  Expect(outcome.replies == 1, scenario, "the write answers once");
  Expect(area->puts < 4, scenario, "it stops writing, " + std::to_string(area->puts) + " puts");
}

std::string DomainOf(const std::string& host) {
  Profile profile;
  ardia::Outcome outcome;
  ardia::Call call(&profile, base::DictValue().Set("hosts", base::ListValue().Append(host)), &outcome);
  ac_registrable_domains(call);
  const base::ListValue* domains = outcome.result.FindList("domains");
  if (!domains || domains->size() != 1 || !(*domains)[0].is_string()) return "<no answer>";
  return (*domains)[0].GetString();
}

void RegistrableDomainsIgnoreCase() {
  const std::string scenario = "registrable domains of mixed-case hosts";
  Expect(DomainOf("www.example.com") == "example.com", scenario, "www.example.com, got " + DomainOf("www.example.com"));
  Expect(DomainOf("Example.COM") == "example.com", scenario, "Example.COM, got " + DomainOf("Example.COM"));
  Expect(DomainOf("App.Example.co.UK") == "example.co.uk", scenario,
         "App.Example.co.UK, got " + DomainOf("App.Example.co.UK"));
  Expect(DomainOf("bad host") == "bad host", scenario, "a host GURL refuses comes back as given");
  Expect(DomainOf("example.com:8080") == "example.com:8080", scenario, "a host with a port comes back as given");
}

}

int main() {
  AWriteWithNoClearLandsWhole();
  ClearBrowsingDataStopsARunningWrite();
  APutAlreadySentWhenTheClearRunsIsTheLast();
  APageWriteAfterTheClearIsKept();
  ClearingOnlyHistoryLeavesAWriteRunning();
  ASiteClearStopsOnlyThatSite();
  AWriteAfterAClearIsNotStopped();
  AClosedProfileStopsTheWrite();
  RegistrableDomainsIgnoreCase();
  if (failures) {
    std::printf("%d failures\n", failures);
    return 1;
  }
  std::puts("site storage scenarios passed");
  return 0;
}
