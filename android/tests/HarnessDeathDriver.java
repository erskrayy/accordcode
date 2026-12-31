package su.accordcode.work;
import java.nio.file.*;
import org.json.JSONObject;

/** Disposable host process. Methods below are the Android production ledger/send/GET paths.
 * Fresh fixture credentials come from the harness, not disk or an Android user's account. */
public final class HarnessDeathDriver {
    public static void main(String[] args)throws Exception{
        Path store=Paths.get(args[0]);Endpoint endpoint=Endpoint.parse(args[1]);
        String token=System.getenv("QA_GUEST_TOKEN"),op=args[2],action=args[3];
        HarnessJobs jobs=HarnessJobsTest.open(store);
        if("stopped".equals(op)){
            jobs.reset(null);jobs.submit(token,"codex",action,()->false,()->{throw new AssertionError("POST while stopped");});
            System.out.println("stopped");return; // Does not contact or start the guest
        }
        ApiClient auth=new ApiClient(endpoint);auth.verifyServer();JSONObject me=auth.get("/devices/me",token);
        if(!"admin".equals(me.optString("role"))||!"approved".equals(me.optString("status")))throw new AssertionError("Unauthorized mock boot");
        jobs.reset(token);HarnessApi api=new HarnessApi(endpoint,token);
        if("submit".equals(op)){jobs.submit(token,"codex",action,()->true,()->api.install("codex",action));}
        else if("review".equals(op)||"ack".equals(op)){
            HarnessJobs.Entry e=jobs.pending(token,"codex");String observed=api.observe("codex");
            boolean prior=jobs.prior(token,e);
            boolean closed="ack".equals(op)&&jobs.acknowledge(token,e,observed);
            System.out.println(observed+" prior="+prior+" closed="+closed);
        }else throw new AssertionError(op);
        System.out.println(jobs.uncertain(token,"codex")?"blocked":jobs.get(token,"codex")!=null?"known":"clear");
    }
}
