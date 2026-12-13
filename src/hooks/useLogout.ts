import { useErrors } from '@/hooks/useErrors';
import { logoutAndUpdateState } from '@/state';
import { useNavigate } from 'react-router-dom';

export function useLogout() {
  const { addError } = useErrors();
  const navigate = useNavigate();

  return () =>
    logoutAndUpdateState()
      .then(() => navigate('/'))
      .catch(addError);
}
