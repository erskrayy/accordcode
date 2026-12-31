package su.accordcode.work;

import org.json.JSONArray;
import org.json.JSONObject;

/** Only fixed local harness routes; no shell command, project path or vendor credential fields. */
final class HarnessApi {
    private final ApiClient api;
    private final String token;
    HarnessApi(Endpoint endpoint,String token){
        if(!endpoint.local)throw new IllegalArgumentException("Harness management requires the local engine.");
        ApiClient.requireToken(token);this.api=new ApiClient(endpoint);this.token=token;
    }
    JSONArray status()throws Exception{return api.get("/harnesses",token).getJSONArray("harnesses");}
    /** Reconciliation is deliberately read-only. Installed state is not an active-job query. */
    String observe(String client)throws Exception{
        client=HarnessPolicy.client(client);String state=null;JSONArray rows=status();
        for(int i=0;i<rows.length();i++){
            JSONObject row=rows.getJSONObject(i);
            if(client.equals(row.optString("client"))){
                if(state!=null)throw new java.io.IOException("Ambiguous harness status");
                state=row.getString("state");
            }
        }
        if(!("managed".equals(state)||"external".equals(state)||"not_installed".equals(state)))
            throw new java.io.IOException("Unknown harness status");
        return state;
    }
    String install(String client,String action)throws Exception{
        return HarnessPolicy.id(api.post("/harnesses/install",token,new JSONObject().put("client",HarnessPolicy.client(client)).put("action",HarnessPolicy.installAction(action)).put("confirm",true)).getString("id"));
    }
    JSONObject job(String id)throws Exception{return api.get("/harnesses/jobs/"+HarnessPolicy.id(id),token);}
    String start(String client,String action,int rows,int cols)throws Exception{
        return HarnessPolicy.id(api.post("/harnesses/terminal",token,new JSONObject().put("client",HarnessPolicy.client(client)).put("action",HarnessPolicy.action(action)).put("rows",HarnessPolicy.rows(rows)).put("cols",HarnessPolicy.columns(cols))).getString("id"));
    }
    JSONObject poll(String id)throws Exception{return api.get(route(id)+"/poll",token);}
    void input(String id,JSONObject frame)throws Exception{
        JSONObject packet=new JSONObject();
        switch(frame.getString("type")){
            case "input":
                String data=frame.getString("data");if(!HarnessPolicy.base64(data))throw new IllegalArgumentException("Invalid input");
                packet.put("type","input").put("data",data);break;
            case "resize":packet.put("type","resize").put("rows",HarnessPolicy.rows(frame.getInt("rows"))).put("cols",HarnessPolicy.columns(frame.getInt("cols")));break;
            case "cancel":packet.put("type","cancel");break;
            default:throw new IllegalArgumentException("Unknown terminal packet");
        }
        api.post(route(id)+"/input",token,packet);
    }
    void cancel(String id)throws Exception{input(id,new JSONObject().put("type","cancel"));}
    void cancelJob(String id)throws Exception{api.post("/harnesses/jobs/"+HarnessPolicy.id(id)+"/cancel",token,new JSONObject());}
    private static String route(String id){return "/harnesses/terminal/"+HarnessPolicy.id(id);}
}
